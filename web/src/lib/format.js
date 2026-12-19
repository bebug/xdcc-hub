/** Fortschritt in Prozent (0 wenn Gesamtgrösse unbekannt), auf 0..100 begrenzt. */
export function pct(d) {
  if (!d || !(d.total > 0)) return 0;
  return Math.min(100, Math.max(0, Math.round((d.received / d.total) * 100)));
}

/** Bytes menschenlesbar (binär: KiB/MiB/GiB). */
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

/** Parst die Daten eines SSE-`download`-Events; null bei kaputtem JSON / fehlender id. */
export function parseDownloadEvent(data) {
  try {
    const d = JSON.parse(data);
    return d && typeof d.id === 'number' ? d : null;
  } catch {
    return null;
  }
}

/** Download-Store: id -> Download, neueste zuerst auslesbar. */
export function applyEvent(store, d) {
  return { ...store, [d.id]: d };
}
export const newestFirst = (store) => Object.values(store).sort((a, b) => b.id - a.id);

/** "24.0MB" / "1.5G" / "700 KB" -> Bytes (Faktor 1024); NaN wenn nicht parsbar. */
export function parseSize(s) {
  const m = /^\s*([\d.]+)\s*([KMGT]?)i?B?\s*$/i.exec(String(s ?? ''));
  if (!m) return NaN;
  const mult = { '': 1, K: 1024, M: 1024 ** 2, G: 1024 ** 3, T: 1024 ** 4 }[m[2].toUpperCase()];
  return parseFloat(m[1]) * mult;
}

/** Dateiendung in Kleinbuchstaben ('' wenn keine). */
export function fileExt(name) {
  const m = /\.([A-Za-z0-9]{1,5})$/.exec(name ?? '');
  return m ? m[1].toLowerCase() : '';
}

/** Typ-Icon (Emoji) anhand der Endung. */
export function typeIcon(name) {
  const e = fileExt(name);
  if (['mkv', 'mp4', 'avi', 'mov', 'wmv'].includes(e)) return '🎬';
  if (['mp3', 'flac', 'ogg', 'wav', 'm4a'].includes(e)) return '🎵';
  if (['zip', 'rar', '7z', 'tar', 'gz', 'iso'].includes(e)) return '📦';
  return '📄';
}

/** Chip-Schlüssel eines Treffers: "server/channel". */
export const chipKey = (h) => `${h.server}/${h.channel}`;

/** Trefferzahl pro Chip, stabil nach Schlüssel sortiert. */
export function chipCounts(results) {
  const m = new Map();
  for (const h of results) m.set(chipKey(h), (m.get(chipKey(h)) ?? 0) + 1);
  return [...m].map(([key, count]) => ({ key, count })).sort((a, b) => a.key.localeCompare(b.key));
}

/** Filtert nach aktiven Chips (leeres Set = alle) und sortiert nach 'name' | 'size' (gross zuerst). */
export function filterSort(results, active, sort) {
  const list = active && active.size ? results.filter((h) => active.has(chipKey(h))) : [...results];
  if (sort === 'size') {
    const sz = (h) => { const n = parseSize(h.size); return Number.isNaN(n) ? -1 : n; };
    return list.sort((a, b) => sz(b) - sz(a));
  }
  return list.sort((a, b) => a.name.localeCompare(b.name));
}

/**
 * Geschwindigkeit (B/s, exponentiell geglättet) aus zwei Fortschritts-Samples.
 * prev: {t, received, speed} | undefined; gibt neues Sample zurück.
 */
export function sample(prev, received, now) {
  if (!prev || now <= prev.t || received < prev.received) return { t: now, received, speed: 0 };
  const inst = ((received - prev.received) * 1000) / (now - prev.t);
  const speed = prev.speed > 0 ? prev.speed * 0.6 + inst * 0.4 : inst;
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

/** Parst die Daten eines SSE-`status`-Events (ServerStatus); null bei kaputtem JSON / fehlender id. */
export function parseStatusEvent(data) {
  try {
    const s = JSON.parse(data);
    return s && typeof s.id === 'string' && Array.isArray(s.channels) ? s : null;
  } catch {
    return null;
  }
}

/** Status-Store: server-id -> ServerStatus (immutabel). */
export function applyStatus(store, s) {
  return { ...store, [s.id]: s };
}

/** Ampel eines Channels: ok (joined), warn (pending), err (failed). */
export function channelLevel(c) {
  return c.state === 'joined' ? 'ok' : c.state === 'pending' ? 'warn' : 'err';
}

/** Ampel + Text für einen Channel; bei Fehlern mit dem Grund. */
export function channelText(c) {
  const label = { joined: 'verbunden', pending: 'tritt bei…', failed: 'Fehler' }[c.state] ?? c.state;
  return c.error && c.state === 'failed' ? `${label}: ${c.error}` : label;
}

/** Ampel eines Servers: err wenn getrennt, warn beim Verbinden/Beitreten, err bei fehlgeschlagenen Channels. */
export function serverLevel(s) {
  if (s.state === 'disconnected') return 'err';
  if (s.state === 'connecting') return 'warn';
  const levels = s.channels.map(channelLevel);
  if (levels.includes('err')) return 'err';
  return levels.includes('warn') ? 'warn' : 'ok';
}

/** Text für den Server: Zustand, ggf. Fehler und Anzahl Reconnects. */
export function serverText(s) {
  const base = { connecting: 'verbindet…', connected: 'verbunden', disconnected: 'getrennt' }[s.state] ?? s.state;
  const err = s.error && s.state === 'disconnected' ? `: ${s.error}` : '';
  const rc = s.reconnects > 0 ? ` (${s.reconnects} Wiederholungen)` : '';
  return base + err + rc;
}

/** Schlechteste Ampel über alle Server ('err' > 'warn' > 'ok'); 'warn' solange noch nichts bekannt ist. */
export function overallLevel(store) {
  const all = Object.values(store);
  if (!all.length) return 'warn';
  const lv = all.map(serverLevel);
  return lv.includes('err') ? 'err' : lv.includes('warn') ? 'warn' : 'ok';
}

/** Parst die Daten eines SSE-`search`-Events; null bei kaputtem JSON / fehlender id. */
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
 * Such-Store: id -> { id, query, state, results, errors }. Ein Event hängt `added` an
 * (ohne Duplikate gleicher Server/Bot/Pack) und übernimmt Status und Fehler. Immutabel.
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
    [ev.id]: { ...cur, query: ev.query, state: ev.state, errors: ev.errors ?? [], results: [...cur.results, ...fresh] }
  };
}

/** Die anzuzeigende Suche: die gewählte id, sonst die neueste bekannte. */
export function pickSearch(store, currentId) {
  if (currentId != null && store[currentId]) return store[currentId];
  const ids = Object.keys(store).map(Number);
  return ids.length ? store[Math.max(...ids)] : null;
}

/** Text für ein fehlgeschlagenes Server-Ergebnis der Suche. */
export function failureText(f) {
  return `${f.server}: ${f.error}`;
}
