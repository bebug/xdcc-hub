<script>
  // Popup with the raw IRC traffic of one server (both directions, passwords masked by the server):
  // registration, NickServ, notices, our commands and the channel talk. Polls for new lines.
  import { onMount } from 'svelte';
  import { filterLog, logTime } from './format.js';

  /** @type {{ server: string, filter?: string, onclose: () => void }} */
  let { server, filter = '', onclose } = $props();

  const KEEP = 1000; // lines kept in the page
  let dialog;
  let box;
  let lines = $state([]);
  let capacity = $state(500);
  let text = $state(filter);
  let chatter = $state(true);
  let follow = $state(true);
  let problem = $state('');
  let copied = $state(false);
  let last = 0;

  const shown = $derived(filterLog(lines, { text, chatter }));

  async function poll() {
    try {
      const r = await fetch(`/api/servers/${encodeURIComponent(server)}/log?after=${last}`);
      if (!r.ok) { problem = `The server answered ${r.status}.`; return; }
      problem = '';
      const j = await r.json();
      capacity = j.capacity ?? capacity;
      if (j.lines.length) {
        last = j.lines[j.lines.length - 1].seq;
        lines = [...lines, ...j.lines].slice(-KEEP);
        if (follow) queueMicrotask(() => box && (box.scrollTop = box.scrollHeight));
      }
    } catch (e) {
      problem = `Could not reach the hub: ${e.message}`;
    }
  }

  function onScroll() {
    // scrolling up pauses following, scrolling back to the end resumes it
    follow = box.scrollHeight - box.scrollTop - box.clientHeight < 24;
  }

  function copyAll() {
    const t = shown.map((l) => `${logTime(l.ts)} ${l.dir === 'out' ? '>>' : l.dir === 'in' ? '<<' : '--'} ${l.text}`).join('\n');
    const done = () => { copied = true; setTimeout(() => (copied = false), 2000); };
    // navigator.clipboard only exists on https/localhost
    if (navigator.clipboard?.writeText) navigator.clipboard.writeText(t).then(done, () => {});
    else {
      const ta = document.createElement('textarea');
      ta.value = t; document.body.appendChild(ta); ta.select();
      try { if (document.execCommand('copy')) done(); } catch {}
      ta.remove();
    }
  }

  function close() {
    if (dialog?.open) dialog.close();
    onclose();
  }

  onMount(() => {
    dialog.showModal();
    poll();
    const t = setInterval(poll, 1500);
    return () => clearInterval(t);
  });
</script>

<dialog bind:this={dialog} class="log" aria-label={`IRC log: ${server}`} oncancel={(e) => { e.preventDefault(); close(); }} onkeydown={(e) => { if (e.key === 'Escape') { e.preventDefault(); close(); } }} onclick={(e) => { if (e.target === dialog) close(); }}>
  <div class="head">
    <strong class="title">IRC log · {server}</strong>
    <button type="button" class="x" onclick={close} aria-label="Close log" title="Close (Esc)">✕</button>
  </div>
  <div class="tools">
    <input type="search" bind:value={text} placeholder="Filter (e.g. nickserv, 433, #channel)" aria-label="Filter log lines" />
    <label><input type="checkbox" bind:checked={chatter} /> channel talk</label>
    <button type="button" onclick={copyAll}>{copied ? 'Copied' : 'Copy'}</button>
  </div>
  <div class="lines" bind:this={box} onscroll={onScroll} role="log" aria-label="IRC lines" aria-live="off">
    {#each shown as l (l.seq)}
      <div class="ln {l.dir}"><span class="t">{logTime(l.ts)}</span><span class="d" aria-hidden="true">{l.dir === 'out' ? '»' : l.dir === 'in' ? '«' : '·'}</span><span class="x-text">{l.text}</span></div>
    {:else}
      <p class="empty">{lines.length ? 'No line matches the filter.' : 'Nothing logged yet.'}</p>
    {/each}
  </div>
  <div class="foot">
    {#if problem}<span class="bad" role="alert">{problem}</span>{/if}
    <span class="meta">{shown.length} of {lines.length} lines · the hub keeps the last {capacity} control lines and {capacity} channel lines per server · passwords are masked</span>
    {#if !follow}<button type="button" onclick={() => { follow = true; box.scrollTop = box.scrollHeight; }}>↓ Latest</button>{/if}
  </div>
</dialog>

<style>
  .log { width: min(70rem, 96vw); height: min(40rem, 90vh); padding: 0; border: 1px solid var(--border); border-radius: var(--radius); background: var(--card); color: var(--text); }
  .log[open] { display: flex; flex-direction: column; }
  .log::backdrop { background: rgb(0 0 0 / 0.7); }
  .head { display: flex; align-items: center; gap: 0.75rem; padding: 0.6rem 0.9rem; border-bottom: 1px solid var(--border); }
  .title { flex: 1; }
  .tools { display: flex; flex-wrap: wrap; align-items: center; gap: 0.5rem 0.9rem; padding: 0.5rem 0.9rem; }
  .tools input[type='search'] { flex: 1 1 14rem; min-width: 0; font: inherit; padding: 0.35rem 0.5rem; color: var(--text); background: var(--bg); border: 1px solid var(--border); border-radius: var(--radius); }
  .tools label { display: flex; align-items: center; gap: 0.35rem; white-space: nowrap; }
  .lines { flex: 1; overflow: auto; font-family: var(--mono); font-size: 0.8rem; line-height: 1.45; padding: 0.4rem 0.9rem; background: var(--bg); }
  .ln { display: flex; gap: 0.5rem; }
  .ln .t { color: var(--muted); flex: none; }
  .ln .d { flex: none; width: 1ch; }
  .ln .x-text { white-space: pre-wrap; overflow-wrap: anywhere; min-width: 0; }
  .ln.out .d, .ln.out .x-text { color: var(--accent); }
  .ln.info .x-text { color: var(--muted); font-style: italic; }
  .empty { color: var(--muted); }
  .foot { display: flex; flex-wrap: wrap; align-items: center; gap: 0.4rem 0.9rem; padding: 0.5rem 0.9rem; border-top: 1px solid var(--border); }
  .meta { color: var(--muted); font-size: 0.8rem; flex: 1; }
  .bad { color: #fecaca; }
  @media (max-width: 640px) {
    .log { width: 100vw; max-width: 100vw; height: 100dvh; max-height: 100dvh; border: 0; border-radius: 0; }
    .tools input[type='search'] { font-size: 1rem; }
    .lines { font-size: 0.72rem; }
    .ln .t { display: none; }
  }
</style>
