import { describe, it, expect } from 'vitest';
import { clientId, withClient } from './client.js';

const fakeStorage = () => {
  const m = new Map();
  return { getItem: (k) => m.get(k) ?? null, setItem: (k, v) => m.set(k, v) };
};

describe('clientId', () => {
  it('erzeugt eine id und behält sie pro Storage (= pro Fenster)', () => {
    const a = fakeStorage();
    const id1 = clientId(a, () => 'aaaaaaaa-1111');
    expect(id1).toBe('aaaaaaaa-1111');
    expect(clientId(a, () => 'zzzzzzzz-9999')).toBe(id1);
  });
  it('zwei Fenster (zwei Storages) bekommen verschiedene ids', () => {
    let n = 0;
    const gen = () => `window-${++n}-xxxx`;
    expect(clientId(fakeStorage(), gen)).not.toBe(clientId(fakeStorage(), gen));
  });
  it('ersetzt ungültige gespeicherte Werte', () => {
    const s = fakeStorage();
    s.setItem('client-id', 'x y!');
    expect(clientId(s, () => 'valid-id-12345')).toBe('valid-id-12345');
  });
  it('withClient hängt den Parameter korrekt an', () => {
    expect(withClient('/api/events', 'abc-12345')).toBe('/api/events?client=abc-12345');
    expect(withClient('/a?x=1', 'abc-12345')).toBe('/a?x=1&client=abc-12345');
  });
});
