import { describe, it, expect } from 'vitest';
import { pct, formatBytes, parseDownloadEvent, applyEvent, newestFirst } from './format.js';

describe('pct', () => {
  it('berechnet Prozent', () => expect(pct({ received: 1, total: 4 })).toBe(25));
  it('0 bei unbekannter Grösse', () => expect(pct({ received: 5, total: 0 })).toBe(0));
  it('begrenzt auf 100', () => expect(pct({ received: 9, total: 3 })).toBe(100));
});

describe('formatBytes', () => {
  it('Bytes', () => expect(formatBytes(512)).toBe('512 B'));
  it('MiB', () => expect(formatBytes(4 * 1024 * 1024)).toBe('4.0 MiB'));
  it('ungültig', () => expect(formatBytes(-1)).toBe('–'));
});

describe('SSE-Events', () => {
  it('parst gültiges Event', () => expect(parseDownloadEvent('{"id":3}')).toEqual({ id: 3 }));
  it('null bei kaputtem JSON', () => expect(parseDownloadEvent('{x')).toBeNull());
  it('null ohne id', () => expect(parseDownloadEvent('{"a":1}')).toBeNull());
});

describe('Store', () => {
  it('ersetzt per id und sortiert neueste zuerst', () => {
    let s = applyEvent({}, { id: 1, status: 'queued' });
    s = applyEvent(s, { id: 2, status: 'queued' });
    s = applyEvent(s, { id: 1, status: 'done' });
    expect(newestFirst(s).map((d) => d.id)).toEqual([2, 1]);
    expect(s[1].status).toBe('done');
  });
});
