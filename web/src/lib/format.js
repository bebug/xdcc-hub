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
