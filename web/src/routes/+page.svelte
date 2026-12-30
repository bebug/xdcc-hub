<script>
  import { onMount } from 'svelte';
  import { clientId, withClient } from '../lib/client.js';
  import { fly } from 'svelte/transition';
  import Player from '../lib/Player.svelte';
  import ServerLog from '../lib/ServerLog.svelte';
  import ManualDownload from '../lib/ManualDownload.svelte';
  import { pct, parseDownloadEvent, applyEvent, newestFirst, typeIcon, isVideo, chipKey, chipCounts, filterSort, sample, etaSeconds, formatEta, formatBytes, statusClass, textFilter, parseSearchEvent, applySearchEvent, pickSearch, failureText, parseStatusEvent, applyStatus, channelLevel, channelText, serverLevel, serverText, overallLevel, connSummary } from '../lib/format.js';

  let active = $state(new Set());
  let sort = $state('name');
  const chips = $derived(chipCounts(results));
  let filterText = $state('');
  const visible = $derived(filterSort(textFilter(results, filterText), active, sort));

  function toggleChip(key) {
    const s = new Set(active);
    if (s.has(key)) s.delete(key); else s.add(key);
    active = s;
  }

  let q = $state('');
  let searchMap = $state({});
  let currentId = $state(null);
  let starting = $state(false);
  const current = $derived(pickSearch(searchMap, currentId));
  const results = $derived(current?.results ?? []);
  const searched = $derived(current != null);
  const lastQuery = $derived(current?.query ?? '');
  const searching = $derived(starting || current?.state === 'running');
  let error = $state('');
  let cid = $state('');
  const hdr = () => ({ 'x-client-id': cid });
  let downloads = $state({});
  let servers = $state({});
  const conn = $derived(overallLevel(servers));
  let connOpen = $state(false); // the server/channel list is collapsed until opened (it rarely matters)
  const connText = $derived(connSummary(servers));
  // bots the user already met (search results, downloads): suggested first in the manual download form
  const knownBots = $derived([
    ...results.map((r) => ({ server: r.server, bot: r.bot })),
    ...Object.values(downloads).map((d) => ({ server: d.server, bot: d.bot }))
  ]);

  // manual download: the same request as the Download button of a search result
  const manual = (server, bot, pack) => download({ server, bot, pack });

  async function search(e) {
    e.preventDefault();
    if (!q.trim() || searching) return;
    starting = true;
    error = '';
    try {
      const r = await fetch('/api/searches', {
        method: 'POST',
        headers: { 'content-type': 'application/json', ...hdr() },
        body: JSON.stringify({ q: q.trim() })
      });
      if (r.status === 429) {
        error = 'The search queue is full – please try again in a moment.';
        return;
      }
      if (!r.ok) throw new Error(await r.text());
      const info = await r.json();
      // The first events may already be here; make sure the new search exists in the store.
      searchMap = applySearchEvent(searchMap, { id: info.id, query: info.query, state: info.state, added: [], errors: [] });
      currentId = info.id;
      active = new Set();
      filterText = '';
    } catch (err) {
      error = String(err);
    } finally {
      starting = false;
    }
  }

  let toasts = $state([]);
  let rates = $state({}); // id -> {speed, eta}, refreshed once per second
  let samples = {};
  let toastId = 0;
  const seenDone = new Set();

  function toast(text, kind = 'ok') {
    const id = ++toastId;
    toasts = [...toasts, { id, text, kind }];
    setTimeout(() => (toasts = toasts.filter((t) => t.id !== id)), 4000);
  }

  function track(d) {
    const s = sample(samples[d.id], d.received, Date.now());
    samples[d.id] = s;
    if (d.status !== 'running') rates = { ...rates, [d.id]: undefined };
    else if (rates[d.id]?.t !== s.t) rates = { ...rates, [d.id]: { t: s.t, speed: s.speed, eta: etaSeconds(d, s.speed) } };
    if (d.status === 'done' && !seenDone.has(d.id)) { seenDone.add(d.id); toast(`Download #${d.id} finished`); }
    if (d.status === 'failed' && !seenDone.has(d.id)) { seenDone.add(d.id); toast(`Download #${d.id} failed`, 'err'); }
    if (d.status === 'cancelled' && !seenDone.has(d.id)) { seenDone.add(d.id); toast(`Download #${d.id} cancelled`); }
  }

  async function download(hit) {
    // executable file types: make the user confirm (the server can also block them: risky_files=block)
    if (hit.risky && !confirm(`${hit.name}\n\n⚠ ${hit.risky}\n\nDownload anyway?`)) return;
    const r = await fetch('/api/downloads', {
      method: 'POST',
      headers: { 'content-type': 'application/json', ...hdr() },
      body: JSON.stringify({ server: hit.server, bot: hit.bot, pack: hit.pack })
    });
    if (!r.ok) { error = await r.text(); return null; }
    toast('Download started');
    return (await r.json().catch(() => null))?.id ?? null;
  }

  // movie player popup: the id of the download being watched
  let logFor = $state(null); // { server, filter } while the IRC log is open
  let playing = $state(null);
  const playingDownload = $derived(playing != null ? downloads[playing] : null);

  async function stream(hit) {
    const id = await download(hit);
    if (id != null) playing = id;
  }

  const retry = (d) => download({ server: d.server, bot: d.bot, pack: d.pack });

  async function cancel(d) {
    const r = await fetch(`/api/downloads/${d.id}/cancel`, { method: 'POST', headers: hdr() });
    if (!r.ok && r.status !== 409) error = await r.text();
  }

  let qEl;

  function onKey(e) {
    const t = e.target;
    const typing = t instanceof HTMLElement && (t.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(t.tagName));
    if (e.key === '/' && !typing && !e.metaKey && !e.ctrlKey && !e.altKey) {
      e.preventDefault();
      qEl?.focus();
    }
  }

  function toggleTheme() {
    const root = document.documentElement;
    const light = root.dataset.theme
      ? root.dataset.theme === 'light'
      : matchMedia('(prefers-color-scheme: light)').matches;
    root.dataset.theme = light ? 'dark' : 'light';
    try { localStorage.setItem('theme', root.dataset.theme); } catch {}
  }

  onMount(() => {
    try {
      const saved = localStorage.getItem('theme');
      if (saved) document.documentElement.dataset.theme = saved;
    } catch {}
    cid = clientId();
    const es = new EventSource(withClient('/api/events', cid));
    es.addEventListener('download', (ev) => {
      const d = parseDownloadEvent(ev.data);
      if (d) { downloads = applyEvent(downloads, d); track(d); }
    });
    es.addEventListener('search', (ev) => {
      const e = parseSearchEvent(ev.data);
      if (e) searchMap = applySearchEvent(searchMap, e);
    });
    es.addEventListener('status', (ev) => {
      const st = parseStatusEvent(ev.data);
      if (st) servers = applyStatus(servers, st);
    });
    return () => es.close();
  });
</script>

<svelte:window onkeydown={onKey} />

<header class="top">
  <div class="bar">
    <h1><span class="logo" aria-hidden="true">▾</span> xdcc-hub</h1>
    <form role="search" onsubmit={search}>
      <label for="q" class="sr">Search</label>
      <input id="q" type="search" bind:value={q} bind:this={qEl} placeholder="Search…  ( / )" />
      <button type="submit" class="primary" disabled={searching}>{searching ? 'searching…' : 'Search'}</button>
    </form>
    <button type="button" class="icon" onclick={toggleTheme} aria-label="Switch color scheme" title="Switch color scheme">
      <svg width="16" height="16" viewBox="0 0 16 16" aria-hidden="true"><circle cx="8" cy="8" r="6.5" fill="none" stroke="currentColor" stroke-width="1.5"></circle><path d="M8 1.5a6.5 6.5 0 0 1 0 13z" fill="currentColor"></path></svg>
    </button>
  </div>
  <section class="conn" class:open={connOpen} aria-label="Connections" data-level={conn}>
    <button type="button" class="conn-toggle" aria-expanded={connOpen} aria-controls="server-list" onclick={() => (connOpen = !connOpen)}>
      <span class="dot {conn}" aria-hidden="true"></span> Connections{#if connText}<span class="sum">{connText}</span>{/if}
      <span class="chev" aria-hidden="true">{connOpen ? '▴' : '▾'}</span>
    </button>
    {#if !Object.keys(servers).length}
      <p class="muted">Loading connection status…</p>
    {/if}
    <ul class="servers" id="server-list">
      {#each Object.values(servers) as s (s.id)}
        <li class="srv">
          <span class="dot {serverLevel(s)}" aria-hidden="true"></span>
          <strong>{s.id}</strong>
          <button type="button" class="logbtn" onclick={() => (logFor = { server: s.id, filter: '' })} aria-label={`IRC log of ${s.id}`} title="Show the last IRC messages (what the server sent, what we sent)">Log</button>
          <span class="state {serverLevel(s)}">{serverText(s)}</span>
          <ul class="chans">
            {#each s.channels as c (c.name)}
              <li class="ch" title={channelText(c)}>
                <span class="dot {channelLevel(c)}" aria-hidden="true"></span><button type="button" class="chanbtn" onclick={() => (logFor = { server: s.id, filter: c.name })} aria-label={`Chat log of ${c.name} on ${s.id}`} title="Show the last messages in this channel">{c.name}</button><span class="sr">: {channelText(c)}</span>
                {#if s.state === 'connected' && c.state === 'failed' && c.error}<span class="why">{c.error}</span>{/if}
              </li>
            {/each}
          </ul>
        </li>
      {/each}
    </ul>
  </section>
</header>

<main>
  {#if error}<p class="err" role="alert">{error}</p>{/if}

  <ManualDownload {servers} known={knownBots} {hdr} ondownload={manual} />

  {#if current}
    <p class="progress" role="status" aria-live="polite">
      {#if searching}Search running… {results.length} results{:else}Search finished: {results.length} results{/if}
    </p>
    {#if current.errors?.length}
      <ul class="notices" aria-label="Servers without results">
        {#each current.errors as f (f.server)}<li>{failureText(f)}</li>{/each}
      </ul>
    {/if}
  {/if}

  {#if searching && !results.length}
    <div class="skeleton" aria-hidden="true"><i></i><i></i><i></i></div>
  {:else if searched && !results.length}
    <p class="empty">No results for «{lastQuery}».</p>
  {:else if results.length}
    <div class="toolbar">
      <div class="chips" role="group" aria-label="Filter">
        {#each chips as c (c.key)}
          <button type="button" class="chip" aria-pressed={active.has(c.key)} onclick={() => toggleChip(c.key)}>
            {c.key} <span class="count">{c.count}</span>
          </button>
        {/each}
      </div>
      <label class="filter">
        <span class="sr">Filter results</span>
        <input type="search" bind:value={filterText} placeholder="Filter results…" aria-label="Filter results" />
      </label>
      <span class="shown" aria-live="polite">Showing {visible.length} of {results.length}</span>
      <label class="sort">Sort by
        <select bind:value={sort}>
          <option value="name">Name</option>
          <option value="size">Size</option>
        </select>
      </label>
    </div>
    {#if current?.truncated}
      <p class="notices">Only the first {results.length} results are kept – refine your search to see the rest.</p>
    {/if}
    {#if !visible.length}<p class="empty">No results match the filter.</p>{/if}
    <div class="scroll" tabindex="0" role="region" aria-label="Results list (scrollable)">
    <table>
      <caption>Search results</caption>
      <thead>
        <tr>
          <th scope="col"><span class="sr">Type</span></th><th scope="col">Name</th><th scope="col">Size</th><th scope="col">Bot</th>
          <th scope="col">Pack</th><th scope="col">Channel</th><th scope="col">Action</th>
        </tr>
      </thead>
      <tbody>
        {#each visible as hit (chipKey(hit) + hit.bot + hit.pack)}
          <tr class:risky={hit.risky}>
            <td aria-hidden="true">{typeIcon(hit.name)}</td>
            <td class="name">{hit.name}{#if hit.risky} <span class="warn-badge" title={hit.risky}>⚠ executable</span>{/if}</td><td><span class="badge">{hit.size}</span></td>
            <td><span class="tag">{hit.bot}</span></td>
            <td class="mono">#{hit.pack}</td><td><span class="tag">{hit.server}/{hit.channel}</span></td>
            <td>
              <button type="button" class="primary" onclick={() => download(hit)} aria-label={`Download ${hit.name}`}>Download</button>
              {#if isVideo(hit.name)}<button type="button" class="play" onclick={() => stream(hit)} aria-label={`Stream ${hit.name}`} title="Download and watch right away">▶ Stream</button>{/if}
            </td>
          </tr>
        {/each}
      </tbody>
    </table>
    </div>
  {/if}

  {#if Object.keys(downloads).length}
    <h2>Downloads</h2>
    {#each newestFirst(downloads) as d (d.id)}
      <div class="dl {statusClass(d.status)}" role="group" aria-label={`Download ${d.id}`}>
        <div class="dl-head">
          <span class="dl-title">#{d.id} {d.bot} pack {d.pack}</span>
          <span class="status">{d.status}</span>
        </div>
        {#if d.name}<div class="dl-file" title={d.name}>{d.name}</div>{/if}
        <progress max="100" value={pct(d)} aria-label={`Progress of download ${d.id}`}></progress>
        <div class="dl-meta">
          <span>{pct(d)}%</span>
          <span>{formatBytes(d.received)}{d.total > 0 ? ` / ${formatBytes(d.total)}` : ''}</span>
          {#if d.status === 'running'}
            <span class="speed">{formatBytes(rates[d.id]?.speed ?? 0)}/s</span>
            <span class="eta">ETA {formatEta(rates[d.id]?.eta ?? null)}</span>
          {/if}
          <span class="grow"></span>
          {#if d.status === 'done' && d.expired}<span class="expired" title="The file was removed by the server's cleanup job">File removed (expired)</span>{:else if d.status === 'done'}<a href={withClient(`/api/downloads/${d.id}/file`, cid)} download>Save file {d.id}</a>{/if}
          {#if isVideo(d.name) && (d.status === 'running' || (d.status === 'done' && !d.expired))}
            <button type="button" class="play" onclick={() => (playing = d.id)} aria-label={`Play ${d.id}`}>▶ Play</button>
          {/if}
          {#if d.status === 'running' || d.status === 'queued'}
            <button type="button" onclick={() => cancel(d)} aria-label={`Cancel ${d.id}`} title="Cancel">✕</button>
          {/if}
          {#if d.status === 'failed' || d.status === 'cancelled'}
            <button type="button" onclick={() => retry(d)} aria-label={`Retry ${d.id}`} title="Retry">↻</button>
          {/if}
        </div>
        {#if d.risky}<span class="warn-badge" role="alert">⚠ {d.risky}</span>{/if}
        {#if d.scan === 'clean'}<span class="scan-ok">✓ virus scan: clean</span>{:else if d.scan}<span class="warn-badge" role="alert">⚠ {d.scan}</span>{/if}
        {#if d.status === 'queued' && d.note}<span class="note">Bot: {d.note}</span>{/if}
        {#if d.error}<span class="err">{d.error}</span>{/if}
      </div>
    {/each}
  {/if}

  {#if logFor}
    <ServerLog server={logFor.server} filter={logFor.filter} onclose={() => (logFor = null)} />
  {/if}

  {#if playingDownload}
    <Player download={playingDownload} {cid} onclose={() => (playing = null)} />
  {/if}

  <div class="toasts" role="status" aria-live="polite">
    {#each toasts as t (t.id)}<div class="toast {t.kind}" transition:fly={{ y: 16, duration: 150 }}>{t.text}</div>{/each}
  </div>
</main>

<style>
  .top { position: sticky; top: 0; z-index: 10; background: var(--card); border-bottom: 1px solid var(--border); }
  .bar { max-width: 64rem; margin: 0 auto; padding: 0.75rem 1rem; display: flex; align-items: center; gap: 1rem; }
  h1 { margin: 0; font-size: 1.15rem; white-space: nowrap; }
  .logo { color: var(--accent); }
  form { flex: 1; display: flex; gap: 0.5rem; }
  input[type='search'] {
    flex: 1; min-width: 0; font: inherit; font-size: 1.05rem; padding: 0.55rem 0.8rem;
    color: var(--text); background: var(--bg); border: 1px solid var(--border); border-radius: var(--radius);
  }
  input[type='search']::placeholder { color: var(--muted); }
  .icon { width: 2.4rem; padding: 0.4rem 0; }
  .sr { position: absolute; width: 1px; height: 1px; overflow: hidden; clip: rect(0 0 0 0); white-space: nowrap; }
  main { max-width: 64rem; margin: 1.25rem auto; padding: 0 1rem; }
  table { width: 100%; border-collapse: collapse; margin-top: 1rem; }
  caption { text-align: left; font-weight: bold; color: var(--muted); padding-bottom: 0.4rem; }
  th, td { text-align: left; padding: 0.35rem 0.5rem; border-bottom: 1px solid var(--border); }
  th { color: var(--muted); font-weight: 600; position: sticky; top: 0; z-index: 1; background: var(--card); box-shadow: 0 1px 0 var(--border); }
  .scroll { max-height: min(60vh, 32rem); overflow: auto; margin-top: 1rem; border: 1px solid var(--border); border-radius: var(--radius); }
  .scroll:focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; }
  .scroll table { margin-top: 0; }
  .filter input { min-width: 12rem; }
  tr.risky td { background: color-mix(in srgb, var(--err) 10%, transparent); }
  .play { white-space: nowrap; }
  .dl-file { font-family: var(--mono); font-size: 0.8rem; color: var(--muted); overflow-wrap: anywhere; margin: 0.15rem 0; }
  .logbtn { font-size: 0.75rem; padding: 0.1rem 0.5rem; margin-left: 0.25rem; }
  .chanbtn { all: unset; cursor: pointer; text-decoration: underline dotted; text-underline-offset: 3px; }
  .chanbtn:focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; }
  .warn-badge { display: inline-block; font-size: 0.75rem; font-weight: 600; color: var(--err); border: 1px solid var(--err); border-radius: 6px; padding: 0 0.4rem; margin-left: 0.4rem; white-space: nowrap; }
  .scan-ok { color: var(--ok); font-size: 0.8rem; }
  .expired { color: var(--muted); font-size: 0.85rem; }
  .shown { color: var(--muted); font-size: 0.85rem; }
  .dl { margin: 0.5rem 0; padding: 0.6rem 0.9rem; background: var(--card); border: 1px solid var(--border); border-left: 4px solid var(--accent); border-radius: var(--radius); }
  .dl.ok { border-left-color: var(--ok); }
  .dl.err { border-left-color: var(--err); }
  .dl.warn { border-left-color: var(--warn); }
  .dl-head { display: flex; justify-content: space-between; gap: 1rem; }
  .dl-title { font-weight: 600; }
  .status { color: var(--muted); font-size: 0.85rem; }
  .ok .status { color: var(--ok); }
  .dl.err .status { color: var(--err); }
  .warn .status { color: var(--warn); }
  progress { width: 100%; height: 0.55rem; margin: 0.4rem 0; accent-color: var(--accent); }
  .dl-meta { display: flex; gap: 1rem; align-items: center; font-size: 0.85rem; color: var(--muted); font-family: var(--mono); flex-wrap: wrap; }
  /* fixed widths: a longer number must not push its neighbours around */
  .speed { min-width: 13ch; }
  .eta { min-width: 12ch; }
  .grow { flex: 1; }
  h2 { font-size: 1rem; color: var(--muted); margin: 1.5rem 0 0.5rem; }
  .toasts { position: fixed; right: 1rem; bottom: 1rem; display: grid; gap: 0.5rem; z-index: 20; }
  .toast { background: var(--card); border: 1px solid var(--border); border-left: 4px solid var(--ok); border-radius: var(--radius); padding: 0.5rem 0.9rem; box-shadow: 0 4px 16px #0006; }
  .toast.err { border-left-color: var(--err); }
  .err { color: var(--err); }
  .dl.err, .toast.err { color: var(--text); }
  .toolbar { display: flex; justify-content: space-between; align-items: center; gap: 1rem; flex-wrap: wrap; }
  .chips { display: flex; gap: 0.5rem; flex-wrap: wrap; }
  .chip { border-radius: 999px; padding: 0.25rem 0.75rem; font-size: 0.9rem; }
  .chip[aria-pressed='true'] { background: var(--accent); border-color: var(--accent); color: var(--accent-ink); }
  .count { opacity: 0.8; font-family: var(--mono); margin-left: 0.25rem; }
  .sort { color: var(--muted); font-size: 0.9rem; display: flex; gap: 0.5rem; align-items: center; }
  select { font: inherit; color: var(--text); background: var(--card); border: 1px solid var(--border); border-radius: var(--radius); padding: 0.25rem 0.5rem; }
  .name { word-break: break-all; }
  /* a long file name wraps inside its own column; it must never squeeze the other columns ("Down/load") */
  td.name { word-break: normal; overflow-wrap: anywhere; min-width: 14rem; }
  th, td:not(.name) { white-space: nowrap; }
  td button { white-space: nowrap; }
  .mono { font-family: var(--mono); color: var(--muted); }
  .badge { font-family: var(--mono); font-size: 0.85rem; padding: 0.1rem 0.45rem; border-radius: 6px; background: var(--card); border: 1px solid var(--border); white-space: nowrap; }
  .tag { font-size: 0.85rem; color: var(--accent); white-space: nowrap; }
  tbody tr:hover { background: color-mix(in srgb, var(--accent) 7%, transparent); }
  .empty { color: var(--muted); text-align: center; padding: 3rem 0; }
  .skeleton { display: grid; gap: 0.6rem; margin-top: 1rem; }
  .skeleton i { display: block; height: 2.2rem; border-radius: var(--radius); background: var(--card); animation: pulse 1.2s ease-in-out infinite; }
  @keyframes pulse { 50% { opacity: 0.4; } }
  @media (max-width: 40rem) { .bar { flex-wrap: wrap; } form { order: 3; flex-basis: 100%; } }
  .conn { max-width: 64rem; margin: 0 auto; padding: 0 1rem 0.6rem; font-size: 0.8rem; color: var(--muted); }
  .conn .muted { margin: 0; }
  .servers, .chans { list-style: none; margin: 0; padding: 0; display: flex; flex-wrap: wrap; gap: 0.4rem 1rem; }
  .srv { display: flex; flex-wrap: wrap; align-items: center; gap: 0.35rem 0.6rem; }
  .srv strong { color: var(--text); font-weight: 600; }
  .state.ok { color: var(--ok); } .state.warn { color: var(--warn); } .state.err { color: var(--err); }
  .ch { display: inline-flex; align-items: center; gap: 0.3rem; padding: 0.1rem 0.5rem; border: 1px solid var(--border); border-radius: 999px; font-family: var(--mono); }
  .why { color: var(--err); font-family: var(--font); max-width: 24rem; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .dot { display: inline-block; width: 0.55rem; height: 0.55rem; border-radius: 50%; background: var(--muted); flex: none; }
  .dot.ok { background: var(--ok); } .dot.warn { background: var(--warn); animation: pulse 1.2s ease-in-out infinite; } .dot.err { background: var(--err); }
  @keyframes pulse { 50% { opacity: 0.35; } }
  @media (prefers-reduced-motion: reduce) { .dot.warn { animation: none; } }
  .conn-toggle { display: flex; align-items: center; gap: 0.5rem; width: 100%; text-align: left; font-size: 0.85rem; background: none; border: 0; color: var(--muted); padding: 0.2rem 0; cursor: pointer; }
  .conn-toggle .chev { margin-left: auto; color: var(--muted); }
  .conn-toggle .sum { color: var(--muted); font-size: 0.8rem; }
  .conn:not(.open) .servers, .conn:not(.open) .muted { display: none; }
  .conn .servers { margin-top: 0.4rem; }
  /* ---- phones ---- */
  @media (max-width: 640px) {
    .top { position: static; }
    .bar { flex-wrap: wrap; padding: 0.6rem 0.75rem; gap: 0.5rem; }
    h1 { flex: 1; font-size: 1.05rem; }
    form { order: 3; flex: 1 1 100%; }
    .conn { padding: 0 0.75rem 0.6rem; }
    .conn-toggle { font-size: 0.9rem; }
    .servers { margin-top: 0.5rem; flex-direction: column; }
    .why { max-width: none; white-space: normal; }
    main { padding: 0 0.75rem; margin: 0.75rem auto; padding-bottom: env(safe-area-inset-bottom); }
    .toolbar { gap: 0.5rem; }
    .chips { flex-wrap: nowrap; overflow-x: auto; width: 100%; padding-bottom: 0.25rem; -webkit-overflow-scrolling: touch; }
    .chip { flex: none; }
    .filter { flex: 1 1 100%; }
    .filter input { width: 100%; min-width: 0; font-size: 1rem; }
    .shown { flex: 1; }
    /* results: one card per hit instead of a seven column table */
    .scroll { max-height: none; overflow: visible; border: 0; margin-top: 0.5rem; }
    .scroll table, .scroll tbody { display: block; }
    caption, thead { position: absolute; width: 1px; height: 1px; overflow: hidden; clip: rect(0 0 0 0); white-space: nowrap; }
    tr { display: flex; flex-wrap: wrap; align-items: center; gap: 0.35rem 0.6rem; margin: 0.5rem 0; padding: 0.7rem 0.75rem; background: var(--card); border: 1px solid var(--border); border-radius: var(--radius); }
    td { display: block; padding: 0; border: 0; white-space: normal; }
    td.name { min-width: 0; }
    td:nth-child(1) { flex: 0 0 auto; }
    td.name { flex: 1 1 calc(100% - 2rem); font-weight: 600; }
    td:nth-child(3) { margin-left: 1.9rem; }
    td:last-child { flex: 1 1 100%; margin-top: 0.3rem; display: flex; gap: 0.5rem; }
    td:last-child button { flex: 1; }
    tbody tr:hover { background: var(--card); }
    tr.risky { border-color: var(--err); }
    tr.risky td { background: transparent; }
    .dl-meta { gap: 0.4rem 0.8rem; }
    .dl-head { flex-wrap: wrap; gap: 0.25rem 1rem; }
    .toasts { left: 0.75rem; right: 0.75rem; bottom: calc(0.75rem + env(safe-area-inset-bottom)); }
  }
  /* touch screens: finger sized targets (and 16px inputs so iOS does not zoom in) */
  @media (pointer: coarse) {
    button, select, input[type='search'] { min-height: 44px; }
    input[type='search'] { font-size: 1rem; }
    .chip { min-height: 40px; }
    .dl-meta a { display: inline-flex; align-items: center; min-height: 44px; }
    .icon { width: 2.8rem; }
  }

  .progress { margin: 0.25rem 0 0.5rem; color: var(--muted); font-size: 0.85rem; }
  .notices { margin: 0 0 0.75rem; padding-left: 1.1rem; color: var(--warn); font-size: 0.8rem; }
  .note { color: var(--warn); font-size: 0.8rem; }
</style>
