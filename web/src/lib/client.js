function defaultStorage() {
  try { return sessionStorage; } catch { return { getItem: () => null, setItem() {} }; } // blocked storage
}

/**
 * Browser-window id. Kept in sessionStorage = one id per tab/window (reload keeps it, a new tab
 * gets its own). It only separates what each window sees; it is not authentication.
 */
/**
 * A random id. `crypto.randomUUID` only exists in secure contexts (https or localhost): over plain
 * http://xdcc.local or http://192.168.x.y it is undefined and calling it crashed the whole page.
 * `getRandomValues` works everywhere; Math.random is the last resort (the id is no secret).
 */
export function randomId(c = globalThis.crypto) {
  if (c && typeof c.randomUUID === 'function') return c.randomUUID();
  const b = new Uint8Array(16);
  if (c && typeof c.getRandomValues === 'function') c.getRandomValues(b);
  else for (let i = 0; i < 16; i++) b[i] = Math.floor(Math.random() * 256);
  return Array.from(b, (x) => x.toString(16).padStart(2, '0')).join('');
}

export function clientId(storage = defaultStorage(), gen = randomId) {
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
