<script>
  import { onMount } from 'svelte';
  import { pct, parseDownloadEvent, applyEvent, newestFirst } from '../lib/format.js';

  let q = $state('');
  let results = $state([]);
  let searching = $state(false);
  let error = $state('');
  let downloads = $state({});

  async function search(e) {
    e.preventDefault();
    if (!q.trim()) return;
    searching = true;
    error = '';
    try {
      const r = await fetch('/api/search?q=' + encodeURIComponent(q));
      if (!r.ok) throw new Error(await r.text());
      results = (await r.json()).results;
    } catch (err) {
      error = String(err);
    } finally {
      searching = false;
    }
  }

  async function download(hit) {
    const r = await fetch('/api/downloads', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ server: hit.server, bot: hit.bot, pack: hit.pack })
    });
    if (!r.ok) error = await r.text();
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
    const es = new EventSource('/api/events');
    es.addEventListener('download', (ev) => {
      const d = parseDownloadEvent(ev.data);
      if (d) downloads = applyEvent(downloads, d);
    });
    return () => es.close();
  });
</script>

<svelte:window onkeydown={onKey} />

<header class="top">
  <div class="bar">
    <h1><span class="logo" aria-hidden="true">▾</span> xdcc-hub</h1>
    <form role="search" onsubmit={search}>
      <label for="q" class="sr">Suche</label>
      <input id="q" type="search" bind:value={q} bind:this={qEl} placeholder="Suche…  ( / )" />
      <button type="submit" class="primary" disabled={searching}>{searching ? 'suche…' : 'Suchen'}</button>
    </form>
    <button type="button" class="icon" onclick={toggleTheme} aria-label="Farbschema wechseln" title="Farbschema wechseln">◐</button>
  </div>
</header>

<main>
  {#if error}<p class="err" role="alert">{error}</p>{/if}

  {#if results.length}
    <table>
      <caption>Suchergebnisse</caption>
      <thead>
        <tr>
          <th scope="col">Name</th><th scope="col">Grösse</th><th scope="col">Bot</th>
          <th scope="col">Pack</th><th scope="col">Channel</th><th scope="col">Aktion</th>
        </tr>
      </thead>
      <tbody>
        {#each results as hit}
          <tr>
            <td>{hit.name}</td><td>{hit.size}</td><td>{hit.bot}</td>
            <td>#{hit.pack}</td><td>{hit.server}/{hit.channel}</td>
            <td>
              <button type="button" onclick={() => download(hit)} aria-label={`Download ${hit.name}`}>Download</button>
            </td>
          </tr>
        {/each}
      </tbody>
    </table>
  {/if}

  {#if Object.keys(downloads).length}
    <h2>Downloads</h2>
    {#each newestFirst(downloads) as d (d.id)}
      <div class="dl" role="group" aria-label={`Download ${d.id}`}>
        <span>#{d.id} {d.bot} pack {d.pack} — {d.status}</span>
        <progress max="100" value={pct(d)} aria-label={`Fortschritt Download ${d.id}`}></progress> {pct(d)}%
        {#if d.status === 'done'}<a href={`/api/downloads/${d.id}/file`} download>Datei {d.id} laden</a>{/if}
        {#if d.error}<span class="err">{d.error}</span>{/if}
      </div>
    {/each}
  {/if}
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
  th { color: var(--muted); font-weight: 600; }
  .dl { margin: 0.4rem 0; padding: 0.5rem 0.75rem; background: var(--card); border: 1px solid var(--border); border-radius: var(--radius); }
  .err { color: var(--err); }
  @media (max-width: 40rem) { .bar { flex-wrap: wrap; } form { order: 3; flex-basis: 100%; } }
</style>
