/** Progress in percent (0 if the total size is unknown), clamped to 0..100. */
export function pct(d) {
  if (!d || !(d.total > 0)) return 0;
  return Math.min(100, Math.max(0, Math.round((d.received / d.total) * 100)));
}

/** Human-readable bytes (binary: KiB/MiB/GiB). */
export function formatBytes(n) {
  if (!Number.isFinite(n) || n < 0) return '–';
  const units = ['B', 'KiB', 'MiB', 'GiB', 'TiB'];
  let i = 0;
  while (n >= 1024 && i < units.length - 1) {
    n /= 1024;
    i++;
  }
  return `${i === 0 ? n : n.toFixed(1)} ${units[i]}`;
}

/** Parses the data of an SSE `download` event; null for broken JSON / missing id. */
export function parseDownloadEvent(data) {
  try {
    const d = JSON.parse(data);
    return d && typeof d.id === 'number' ? d : null;
  } catch {
    return null;
  }
}

/** Download store: id -> download, readable newest first. */
export function applyEvent(store, d) {
  return { ...store, [d.id]: d };
}
export const newestFirst = (store) => Object.values(store).sort((a, b) => b.id - a.id);

/** "24.0MB" / "1.5G" / "700 KB" -> bytes (factor 1024); NaN if not parsable. */
export function parseSize(s) {
  const m = /^\s*([\d.]+)\s*([KMGT]?)i?B?\s*$/i.exec(String(s ?? ''));
  if (!m) return NaN;
  const mult = { '': 1, K: 1024, M: 1024 ** 2, G: 1024 ** 3, T: 1024 ** 4 }[m[2].toUpperCase()];
  return parseFloat(m[1]) * mult;
}

/** File extension in lower case ('' if none). */
export function fileExt(name) {
  const m = /\.([A-Za-z0-9]{1,5})$/.exec(name ?? '');
  return m ? m[1].toLowerCase() : '';
}

/** Containers a browser may be able to play (the server streams exactly these). */
export const VIDEO_EXT = ['mp4', 'm4v', 'webm', 'mkv', 'mov', 'ogv'];
export const isVideo = (name) => VIDEO_EXT.includes(fileExt(name));

/** Type icon (emoji) based on the extension. */
export function typeIcon(name) {
  const e = fileExt(name);
  if (['mkv', 'mp4', 'avi', 'mov', 'wmv'].includes(e)) return '🎬';
  if (['mp3', 'flac', 'ogg', 'wav', 'm4a'].includes(e)) return '🎵';
  if (['zip', 'rar', '7z', 'tar', 'gz', 'iso'].includes(e)) return '📦';
  return '📄';
}

/** Chip key of a result: "server/channel". */
export const chipKey = (h) => `${h.server}/${h.channel}`;

/** Result count per chip, sorted stably by key. */
export function chipCounts(results) {
  const m = new Map();
  for (const h of results) m.set(chipKey(h), (m.get(chipKey(h)) ?? 0) + 1);
  return [...m].map(([key, count]) => ({ key, count })).sort((a, b) => a.key.localeCompare(b.key));
}

/** Filters by active chips (empty set = all) and sorts by 'name' | 'size' (largest first). */
export function filterSort(results, active, sort) {
  const list = active && active.size ? results.filter((h) => active.has(chipKey(h))) : [...results];
  if (sort === 'size') {
    const sz = (h) => { const n = parseSize(h.size); return Number.isNaN(n) ? -1 : n; };
    return list.sort((a, b) => sz(b) - sz(a));
  }
  return list.sort((a, b) => a.name.localeCompare(b.name));
}

/**
 * Text filter over name, bot, channel and server: every word of `text` must occur
 * (case-insensitive; `.`, `_`, `-` count as spaces). Empty text = no filtering.
 */
export function textFilter(results, text) {
  const norm = (s) => String(s).toLowerCase().replace(/[._-]/g, ' ');
  const words = norm(text ?? '').split(/\s+/).filter(Boolean);
  if (!words.length) return results;
  return results.filter((h) => {
    const hay = norm(`${h.name} ${h.bot} ${h.channel} ${h.server}`);
    return words.every((w) => hay.includes(w));
  });
}

/**
 * Speed (B/s, exponentially smoothed) from two progress samples.
 * prev: {t, received, speed} | undefined; returns the new sample.
 */
export function sample(prev, received, now) {
  if (!prev || now <= prev.t || received < prev.received) return { t: now, received, speed: 0 };
  // one new value per second: progress events arrive far too often to read
  if (now - prev.t < 1000) return prev;
  const inst = ((received - prev.received) * 1000) / (now - prev.t);
  const speed = prev.speed > 0 ? prev.speed * 0.7 + inst * 0.3 : inst;
  return { t: now, received, speed };
}

/** Restdauer in Sekunden; null wenn unbekannt. */
export function etaSeconds(d, speed) {
  if (!(speed > 0) || !(d?.total > 0)) return null;
  return Math.max(0, Math.round((d.total - d.received) / speed));
}

/** 75 -> "1:15", 3700 -> "1:01:40"; null -> "–". */
export function formatEta(s) {
  if (s == null) return '–';
  const h = Math.floor(s / 3600), m = Math.floor((s % 3600) / 60), sec = s % 60;
  const p = (n) => String(n).padStart(2, '0');
  return h ? `${h}:${p(m)}:${p(sec)}` : `${m}:${p(sec)}`;
}

/** Status -> Farbklasse (warn/ok/err/run). */
export function statusClass(status) {
  if (status === 'done') return 'ok';
  if (status === 'failed' || status === 'error') return 'err';
  if (status === 'queued' || status === 'waiting' || status === 'cancelled') return 'warn';
  return 'run';
}

/** Parses the data of an SSE `status` event (ServerStatus); null for broken JSON / missing id. */
export function parseStatusEvent(data) {
  try {
    const s = JSON.parse(data);
    return s && typeof s.id === 'string' && Array.isArray(s.channels) ? s : null;
  } catch {
    return null;
  }
}

/** Status store: server id -> ServerStatus (immutable). */
export function applyStatus(store, s) {
  return { ...store, [s.id]: s };
}

/** Traffic light of a channel: ok (joined), warn (pending), err (failed). */
export function channelLevel(c) {
  return c.state === 'joined' ? 'ok' : c.state === 'pending' ? 'warn' : 'err';
}

/** Text for a channel; with the reason when it failed. */
export function channelText(c) {
  const label = { joined: 'joined', pending: 'joining…', failed: 'error' }[c.state] ?? c.state;
  return c.error && c.state === 'failed' ? `${label}: ${c.error}` : label;
}

/** Traffic light of a server: err if disconnected, warn while connecting/joining, err if a channel failed. */
export function serverLevel(s) {
  if (s.state === 'disconnected') return 'err';
  if (s.state === 'connecting') return 'warn';
  const levels = s.channels.map(channelLevel);
  if (levels.includes('err')) return 'err';
  return levels.includes('warn') ? 'warn' : 'ok';
}

/** Text for the server: state, plus error and reconnect count if any. */
export function serverText(s) {
  const base = { connecting: 'connecting…', connected: 'connected', disconnected: 'disconnected' }[s.state] ?? s.state;
  const err = s.error && s.state === 'disconnected' ? `: ${s.error}` : '';
  const rc = s.reconnects > 0 ? ` (${s.reconnects} retries)` : '';
  return base + err + rc;
}

/** Worst traffic light over all servers ('err' > 'warn' > 'ok'); 'warn' while nothing is known yet. */
export function overallLevel(store) {
  const all = Object.values(store);
  if (!all.length) return 'warn';
  const lv = all.map(serverLevel);
  return lv.includes('err') ? 'err' : lv.includes('warn') ? 'warn' : 'ok';
}

/** Parses the data of an SSE `search` event; null for broken JSON / missing id. */
export function parseSearchEvent(data) {
  try {
    const e = JSON.parse(data);
    return e && typeof e.id === 'number' && Array.isArray(e.added) ? e : null;
  } catch {
    return null;
  }
}

const hitKey = (r) => `${r.server}\u0000${r.bot}\u0000${r.pack}`;

/**
 * Search store: id -> { id, query, state, results, errors }. An event appends `added`
 * (no duplicates of the same server/bot/pack) and takes over state and errors. Immutable.
 */
export function applySearchEvent(store, ev) {
  const cur = store[ev.id] ?? { id: ev.id, query: ev.query, state: 'running', results: [], errors: [] };
  const seen = new Set(cur.results.map(hitKey));
  const fresh = ev.added.filter((r) => {
    const k = hitKey(r);
    if (seen.has(k)) return false;
    seen.add(k);
    return true;
  });
  return {
    ...store,
    [ev.id]: {
      ...cur,
      query: ev.query,
      state: ev.state,
      errors: ev.errors ?? [],
      truncated: Boolean(ev.truncated || cur.truncated),
      results: [...cur.results, ...fresh]
    }
  };
}

/** The search to show: the selected id, otherwise the newest known one. */
export function pickSearch(store, currentId) {
  if (currentId != null && store[currentId]) return store[currentId];
  const ids = Object.keys(store).map(Number);
  return ids.length ? store[Math.max(...ids)] : null;
}

/** Text for a server that could not be searched. */
export function failureText(f) {
  return `${f.server}: ${f.error}`;
}

/** Lines of the IRC log that match the filter text (any part of the line, case-insensitive) and the
 *  "channel talk" switch. Lines that are not channel talk always stay (they explain failed logins). */
export function filterLog(lines, { text = '', chatter = true } = {}) {
  const q = String(text).trim().toLowerCase();
  return lines.filter((l) => (chatter || !l.chatter) && (!q || l.text.toLowerCase().includes(q)));
}

/** HH:MM:SS in local time for a unix millisecond timestamp. */
export function logTime(ts) {
  const d = new Date(ts);
  const p = (n) => String(n).padStart(2, '0');
  return `${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}`;
}

/** Pack number from what a person types: `123`, `#123`, ` # 123 `. Null when it is not a pack number. */
export function parsePack(text) {
  const m = /^\s*#?\s*(\d{1,9})\s*$/.exec(String(text ?? ''));
  if (!m) return null;
  const n = Number(m[1]);
  return n > 0 && n <= 4294967295 ? n : null;
}

const BOTLIKE = /bot|xdcc|serv|pack|search|\||\[|^ts-/i;

/** Bot candidates for the manual download form, best first: bots seen in searches/downloads (`known`),
 *  nicks that look like bots, then everybody else. Each entry: `{ nick, label }`. */
export function rankBots(users, known = []) {
  const k = new Set(known.map((n) => n.toLowerCase()));
  const seen = new Set();
  const out = [];
  const add = (nick, rank, label) => {
    const key = nick.toLowerCase();
    if (seen.has(key)) return;
    seen.add(key);
    out.push({ nick, rank, label });
  };
  for (const n of known) add(n, 0, 'from your searches');
  for (const u of users) {
    const nick = typeof u === 'string' ? u : u.nick;
    const pre = typeof u === 'string' ? '' : u.prefix;
    if (k.has(nick.toLowerCase())) continue;
    if (BOTLIKE.test(nick)) add(nick, 1, pre ? `bot? ${pre}` : 'bot?');
    else add(nick, 2, pre || '');
  }
  return out
    .map((o, i) => ({ ...o, i }))
    .sort((a, b) => a.rank - b.rank || a.i - b.i)
    .map(({ nick, label }) => ({ nick, label }));
}

/** One line for the collapsed connection list: `3 servers · 9/10 channels joined`. */
export function connSummary(store) {
  const all = Object.values(store);
  if (!all.length) return '';
  const chans = all.flatMap((s) => s.channels ?? []);
  const joined = chans.filter((c) => c.state === 'joined').length;
  return `${all.length} server${all.length === 1 ? '' : 's'} · ${joined}/${chans.length} channels joined`;
}
