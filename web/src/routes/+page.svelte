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

  onMount(() => {
    const es = new EventSource('/api/events');
    es.addEventListener('download', (ev) => {
      const d = parseDownloadEvent(ev.data);
      if (d) downloads = applyEvent(downloads, d);
    });
    return () => es.close();
  });
</script>

<main>
  <h1>xdcc-hub</h1>
  <form role="search" onsubmit={search}>
    <label for="q">Suche</label>
    <input id="q" type="search" bind:value={q} placeholder="Suche…" />
    <button type="submit" disabled={searching}>{searching ? 'suche…' : 'Suchen'}</button>
  </form>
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
  main { font-family: system-ui, sans-serif; max-width: 60rem; margin: 2rem auto; padding: 0 1rem; }
  input { width: 60%; padding: 0.4rem; }
  table { width: 100%; border-collapse: collapse; margin-top: 1rem; }
  caption { text-align: left; font-weight: bold; }
  th, td { text-align: left; padding: 0.3rem 0.5rem; border-bottom: 1px solid #ddd; }
  .dl { margin: 0.4rem 0; }
  .err { color: #b00; }
</style>
