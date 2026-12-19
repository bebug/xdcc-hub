import { describe, it, expect } from 'vitest';
import { clientId, withClient } from './client.js';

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
