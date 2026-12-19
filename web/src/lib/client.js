/**
 * Browser-window id. Kept in sessionStorage = one id per tab/window (reload keeps it, a new tab
 * gets its own). It only separates what each window sees; it is not authentication.
 */
export function clientId(storage = sessionStorage, gen = () => crypto.randomUUID()) {
  const valid = (s) => typeof s === 'string' && /^[A-Za-z0-9-]{8,64}$/.test(s);
  let id = null;
  try { id = storage.getItem('client-id'); } catch {}
  if (!valid(id)) {
    id = gen();
    try { storage.setItem('client-id', id); } catch {}
  }
  return id;
}

/** Append `client=<id>` to a URL (for EventSource and plain links, which cannot send headers). */
export function withClient(url, id) {
  return url + (url.includes('?') ? '&' : '?') + 'client=' + encodeURIComponent(id);
}
