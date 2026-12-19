<script>
  // Popup player: plays a movie while it is still being downloaded (the server serves the growing
  // file with Range support) or after it finished.
  import { onMount } from 'svelte';
  import { withClient } from './client.js';
  import { pct, formatBytes } from './format.js';

  /** @type {{ download: any, cid: string, onclose: () => void }} */
  let { download, cid, onclose } = $props();

  // start playing once the first bytes (headers of the container) are there
  const MIN_BYTES = 512 * 1024;

  let dialog;
  let video;
  let src = $state('');
  let problem = $state('');
  let buffering = $state(true);
  let copied = $state(false);
  let urlInput;

  const path = $derived(`/api/downloads/${download.id}/stream`);
  const url = $derived(withClient(path, cid));
  const fullUrl = $derived(typeof location === 'undefined' ? url : location.origin + url);
  const ready = $derived(
    download.status === 'done' ||
      (download.status === 'running' && download.total > 0 && download.received >= Math.min(download.total, MIN_BYTES))
  );
  const stopped = $derived(['failed', 'cancelled'].includes(download.status));

  let probed = false;
  $effect(() => {
    if (!ready || probed || src) return;
    probed = true;
    probe();
  });

  /** Ask the server first: a clear reason ("virus scan is on", "not a video") beats a silent player error. */
  async function probe() {
    try {
      const r = await fetch(url, { headers: { range: 'bytes=0-0', 'x-client-id': cid } });
      await r.body?.cancel();
      if (r.ok) { src = url; return; }
      problem = r.status === 415 ? 'This is not a video file.' : (await r.text().catch(() => '')) || `The server answered ${r.status}.`;
      if (r.status === 409) probed = false; // not ready yet: try again on the next progress update
    } catch (e) {
      problem = `Could not reach the server: ${e.message}`;
    }
  }

  function onError() {
    const code = video?.error?.code;
    problem =
      code === 3
        ? 'The video data could not be decoded (damaged or an unsupported codec).'
        : 'Your browser cannot play this file (container or codec, e.g. HEVC/x265, AC3/DTS audio, or MKV in Safari/Firefox). Use the stream address below in VLC or mpv.';
    buffering = false;
  }

  function copyUrl() {
    const done = () => { copied = true; setTimeout(() => (copied = false), 2000); };
    // navigator.clipboard only exists on https/localhost; plain http on the LAN needs the old way
    if (navigator.clipboard?.writeText) navigator.clipboard.writeText(fullUrl).then(done, () => {});
    else { urlInput?.select(); try { if (document.execCommand('copy')) done(); } catch {} }
  }

  function close() {
    try { video?.pause(); video?.removeAttribute('src'); video?.load(); } catch {} // drops the connection to the server
    if (dialog?.open) dialog.close();
    onclose();
  }

  onMount(() => {
    dialog.showModal();
    return () => { try { video?.pause(); } catch {} };
  });
</script>

<dialog bind:this={dialog} class="player" aria-label={`Player: ${download.name ?? 'movie'}`} oncancel={(e) => { e.preventDefault(); close(); }} onclick={(e) => { if (e.target === dialog) close(); }}>
  <div class="head">
    <strong class="title" title={download.name}>▶ {download.name ?? 'Waiting for the bot…'}</strong>
    <button type="button" class="x" onclick={close} aria-label="Close player" title="Close (Esc)">✕</button>
  </div>

  <div class="stage">
    {#if src}
      <!-- svelte-ignore a11y_media_has_caption -->
      <video
        bind:this={video}
        {src}
        controls
        autoplay
        playsinline
        preload="auto"
        onerror={onError}
        onwaiting={() => (buffering = true)}
        onplaying={() => (buffering = false)}
        oncanplay={() => (buffering = false)}
      ></video>
    {:else if !problem}
      <p class="wait" role="status">
        {#if download.status === 'queued'}Waiting in the bot's queue…{:else if stopped}Download {download.status}.{:else}Waiting for the first data…{/if}
      </p>
    {/if}
    {#if problem}<p class="problem" role="alert">{problem}</p>{/if}
    {#if stopped && download.error}<p class="problem" role="alert">{download.error}</p>{/if}
  </div>

  <div class="foot">
    <progress max="100" value={pct(download)} aria-label="Download progress"></progress>
    <span class="meta">
      {download.status === 'done' ? 'Downloaded' : `${pct(download)}%`}
      · {formatBytes(download.received)}{download.total > 0 ? ` / ${formatBytes(download.total)}` : ''}
      {#if src && buffering && download.status === 'running'} · waiting for more data{/if}
    </span>
    <label class="url">
      <span class="sr">Stream address for VLC or mpv</span>
      <input bind:this={urlInput} readonly value={fullUrl} onfocus={(e) => e.currentTarget.select()} />
    </label>
    <button type="button" onclick={copyUrl}>{copied ? 'Copied' : 'Copy address'}</button>
  </div>
</dialog>

<style>
  .player {
    width: min(64rem, 96vw); max-height: 94vh; padding: 0; border: 1px solid var(--border);
    border-radius: var(--radius); background: var(--card); color: var(--text);
  }
  .player::backdrop { background: rgb(0 0 0 / 0.7); }
  .head { display: flex; align-items: center; gap: 0.75rem; padding: 0.6rem 0.9rem; border-bottom: 1px solid var(--border); }
  .title { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .x { flex: none; }
  .stage { background: #000; min-height: 12rem; display: grid; place-items: center; }
  video { width: 100%; max-height: 72vh; background: #000; display: block; }
  .wait, .problem { margin: 0; padding: 2rem 1.25rem; text-align: center; max-width: 40rem; }
  .wait { color: #cbd5e1; }
  .problem { color: #fecaca; background: #000; }
  .foot { display: flex; flex-wrap: wrap; align-items: center; gap: 0.5rem 0.75rem; padding: 0.6rem 0.9rem; }
  .foot progress { flex: 1 1 12rem; }
  .meta { font-family: var(--mono); font-size: 0.85rem; color: var(--muted); }
  .url { flex: 1 1 100%; display: flex; }
  .url input { flex: 1; min-width: 0; font: inherit; font-family: var(--mono); font-size: 0.8rem; padding: 0.35rem 0.5rem; color: var(--text); background: var(--bg); border: 1px solid var(--border); border-radius: var(--radius); }
  .sr { position: absolute; width: 1px; height: 1px; overflow: hidden; clip: rect(0 0 0 0); white-space: nowrap; }
  @media (max-width: 640px) {
    .player { width: 100vw; max-width: 100vw; height: 100dvh; max-height: 100dvh; border-radius: 0; border: 0; }
    video { max-height: 56vh; }
    .url input { font-size: 1rem; }
  }
</style>
