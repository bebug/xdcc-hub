<script>
  // Manual download: pick server and channel, pick (or type) the bot, enter the pack number, Download.
  // The bots come from live data: the nicks in the channel (the hub follows NAMES/JOIN/PART) plus the bots
  // that showed up in your searches and downloads.
  import { parsePack, rankBots } from './format.js';

  /** @type {{ servers: Record<string, any>, known: Array<{server: string, bot: string}>, hdr: () => Record<string,string>, ondownload: (server: string, bot: string, pack: number) => Promise<any> }} */
  let { servers, known, hdr, ondownload } = $props();

  const KEY = 'xdcc-hub.manual';
  const saved = (() => {
    try { return JSON.parse(sessionStorage.getItem(KEY) ?? localStorage.getItem(KEY) ?? '{}'); } catch { return {}; }
  })();

  let server = $state(saved.server ?? '');
  let channel = $state(saved.channel ?? '');
  let bot = $state(saved.bot ?? '');
  let pack = $state('');
  let open = $state(saved.open ?? false);
  let users = $state([]);
  let joined = $state(true);
  let busy = $state(false);
  let note = $state('');

  const list = $derived(Object.values(servers));
  const current = $derived(servers[server]);
  const channels = $derived(current?.channels ?? []);
  const knownBots = $derived(known.filter((k) => k.server === server).map((k) => k.bot));
  const options = $derived(rankBots(users, knownBots));
  const packNo = $derived(parsePack(pack));
  const botOk = $derived(bot.trim() !== '' && !/\s/.test(bot));
  const ready = $derived(!!current && botOk && packNo != null && !busy);

  // keep the choice valid when the server list arrives / changes
  $effect(() => {
    if (!list.length) return;
    if (!servers[server]) server = list[0].id;
  });
  $effect(() => {
    if (!current) return;
    if (channel && !channels.some((c) => c.name === channel)) channel = '';
    if (!channel) {
      const first = channels.find((c) => c.state === 'joined') ?? channels[0];
      if (first) channel = first.name;
    }
  });

  $effect(() => {
    const data = JSON.stringify({ server, channel, bot, open });
    try { localStorage.setItem(KEY, data); } catch {}
  });

  let seq = 0;
  async function loadUsers() {
    if (!server || !channel) { users = []; return; }
    const mine = ++seq;
    try {
      const r = await fetch(`/api/servers/${encodeURIComponent(server)}/users?channel=${encodeURIComponent(channel)}`);
      if (!r.ok || mine !== seq) return;
      const j = await r.json();
      users = j.users ?? [];
      joined = !!j.joined;
    } catch { /* the form still works with a typed nick */ }
  }
  $effect(() => {
    server; channel;
    if (!open) return;
    loadUsers();
    const t = setInterval(loadUsers, 15000);
    return () => clearInterval(t);
  });

  async function submit(e) {
    e.preventDefault();
    if (!ready) return;
    busy = true;
    note = '';
    try {
      const id = await ondownload(server, bot.trim(), packNo);
      if (id != null) note = `Requested pack #${packNo} from ${bot.trim()}`;
    } finally {
      busy = false;
    }
  }
</script>

<details class="manual" bind:open>
  <summary>Manual download</summary>
  <form onsubmit={submit} aria-label="Manual download">
    <label>
      <span>Server</span>
      <select bind:value={server}>
        {#each list as s (s.id)}<option value={s.id}>{s.id}</option>{/each}
      </select>
    </label>
    <label>
      <span>Channel</span>
      <select bind:value={channel} onchange={() => (note = '')}>
        <option value="">(none)</option>
        {#each channels as c (c.name)}
          <option value={c.name}>{c.name}{c.state === 'joined' ? '' : ` (${c.state})`}</option>
        {/each}
      </select>
    </label>
    <label>
      <span>Bot</span>
      <input bind:value={bot} list="manual-bots" placeholder="pick or type a nick" autocomplete="off" autocapitalize="off" spellcheck="false" onfocus={loadUsers} />
      <datalist id="manual-bots">
        {#each options as o (o.nick)}<option value={o.nick}>{o.label}</option>{/each}
      </datalist>
    </label>
    <label class="pack">
      <span>Pack</span>
      <input bind:value={pack} inputmode="numeric" placeholder="#123" autocomplete="off" aria-invalid={pack !== '' && packNo == null} />
    </label>
    <button type="submit" class="primary" disabled={!ready}>Download</button>
  </form>
  <p class="hint" role="status">
    {#if note}{note}{:else if channel && !joined}Not in {channel} (yet): no nick list, type the bot's nick.{:else if channel}{users.length} nicks in {channel}{knownBots.length ? `, ${new Set(knownBots).size} bot(s) from your searches first` : ''}.{:else}Pick a channel to get its nicks, or type the bot's nick.{/if}
  </p>
</details>

<style>
  .manual { max-width: 64rem; margin: 0 auto 1rem; border: 1px solid var(--border); border-radius: var(--radius); background: var(--card); }
  summary { cursor: pointer; padding: 0.55rem 0.9rem; font-weight: 600; }
  form { display: flex; flex-wrap: wrap; gap: 0.6rem; align-items: end; padding: 0 0.9rem 0.4rem; }
  label { display: flex; flex-direction: column; gap: 0.2rem; font-size: 0.8rem; color: var(--muted); min-width: 0; }
  select, input { font: inherit; color: var(--text); background: var(--bg); border: 1px solid var(--border); border-radius: var(--radius); padding: 0.4rem 0.5rem; min-width: 0; }
  label:nth-child(3) { flex: 1 1 14rem; }
  .pack { width: 7rem; }
  .pack input[aria-invalid='true'] { border-color: var(--err); }
  .hint { margin: 0; padding: 0 0.9rem 0.7rem; font-size: 0.8rem; color: var(--muted); }
  @media (max-width: 640px) {
    form { flex-direction: column; align-items: stretch; }
    label:nth-child(3) { flex: none; }
    select, input { font-size: 1rem; min-height: 44px; }
    .pack { width: auto; }
    button { min-height: 44px; }
  }
</style>
