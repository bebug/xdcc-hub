import { describe, it, expect } from 'vitest';
import { clientId, withClient, randomId } from './client.js';

const fakeStorage = () => {
  const m = new Map();
  return { getItem: (k) => m.get(k) ?? null, setItem: (k, v) => m.set(k, v) };
};

describe('clientId', () => {
  it('creates an id and keeps it per storage (= per window)', () => {
    const a = fakeStorage();
    const id1 = clientId(a, () => 'aaaaaaaa-1111');
    expect(id1).toBe('aaaaaaaa-1111');
    expect(clientId(a, () => 'zzzzzzzz-9999')).toBe(id1);
  });
  it('two windows (two storages) get different ids', () => {
    let n = 0;
    const gen = () => `window-${++n}-xxxx`;
    expect(clientId(fakeStorage(), gen)).not.toBe(clientId(fakeStorage(), gen));
  });
  it('replaces invalid stored values', () => {
    const s = fakeStorage();
    s.setItem('client-id', 'x y!');
    expect(clientId(s, () => 'valid-id-12345')).toBe('valid-id-12345');
  });
  it('withClient appends the parameter correctly', () => {
    expect(withClient('/api/events', 'abc-12345')).toBe('/api/events?client=abc-12345');
    expect(withClient('/a?x=1', 'abc-12345')).toBe('/a?x=1&client=abc-12345');
  });
});

describe('randomId (insecure http contexts have no crypto.randomUUID)', () => {
  const valid = /^[A-Za-z0-9-]{8,64}$/;
  it('uses randomUUID when there is one', () => {
    expect(randomId({ randomUUID: () => 'uuid-from-crypto-1' })).toBe('uuid-from-crypto-1');
  });
  it('falls back to getRandomValues without randomUUID', () => {
    const c = { getRandomValues: (b) => { b.fill(171); return b; } };
    const id = randomId(c);
    expect(id).toBe('ab'.repeat(16));
    expect(id).toMatch(valid);
  });
  it('falls back to Math.random without any crypto', () => {
    for (const c of [undefined, null, {}]) {
      const a = randomId(c);
      expect(a).toMatch(valid);
      expect(a).not.toBe(randomId(c));
    }
  });
  it('clientId works with a crypto that has no randomUUID', () => {
    const store = {};
    const st = { getItem: (k) => store[k] ?? null, setItem: (k, v) => { store[k] = v; } };
    const id = clientId(st, () => randomId({ getRandomValues: (b) => b.fill(7) }));
    expect(id).toMatch(valid);
    expect(clientId(st)).toBe(id);
  });
});
