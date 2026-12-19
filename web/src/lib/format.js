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
