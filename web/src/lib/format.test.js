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

import { parseSize, fileExt, typeIcon, chipCounts, filterSort } from './format.js';

describe('Treffer-Helfer', () => {
  const hits = [
    { server: 'a', channel: '#x', name: 'B.mkv', size: '1.0GB' },
    { server: 'a', channel: '#y', name: 'A.mp3', size: '4.0MB' },
    { server: 'a', channel: '#x', name: 'C.zip', size: '??' }
  ];
  it('parseSize', () => {
    expect(parseSize('4.0MB')).toBe(4 * 1024 ** 2);
    expect(parseSize('1.5G')).toBe(1.5 * 1024 ** 3);
    expect(parseSize('700 KB')).toBe(700 * 1024);
    expect(Number.isNaN(parseSize('??'))).toBe(true);
  });
  it('fileExt/typeIcon', () => {
    expect(fileExt('x.MKV')).toBe('mkv');
    expect(fileExt('noext')).toBe('');
    expect(typeIcon('a.flac')).toBe('🎵');
    expect(typeIcon('a.txt')).toBe('📄');
  });
  it('chipCounts', () => {
    expect(chipCounts(hits)).toEqual([{ key: 'a/#x', count: 2 }, { key: 'a/#y', count: 1 }]);
  });
  it('filterSort', () => {
    expect(filterSort(hits, new Set(['a/#x']), 'name').map((h) => h.name)).toEqual(['B.mkv', 'C.zip']);
    expect(filterSort(hits, new Set(), 'size').map((h) => h.name)).toEqual(['B.mkv', 'A.mp3', 'C.zip']);
    expect(filterSort(hits, null, 'name').map((h) => h.name)).toEqual(['A.mp3', 'B.mkv', 'C.zip']);
  });
});

import { sample, etaSeconds, formatEta, statusClass } from './format.js';

describe('Speed/ETA', () => {
  it('sample', () => {
    const a = sample(undefined, 0, 1000);
    expect(a.speed).toBe(0);
    const b = sample(a, 1000, 2000);
    expect(b.speed).toBe(1000);
    expect(sample(b, 500, 3000).speed).toBe(0); // Reset
  });
  it('eta', () => {
    expect(etaSeconds({ total: 3000, received: 1000 }, 1000)).toBe(2);
    expect(etaSeconds({ total: 0, received: 0 }, 1000)).toBeNull();
    expect(etaSeconds({ total: 10, received: 0 }, 0)).toBeNull();
    expect(formatEta(75)).toBe('1:15');
    expect(formatEta(3700)).toBe('1:01:40');
    expect(formatEta(null)).toBe('–');
  });
  it('statusClass', () => {
    expect(statusClass('done')).toBe('ok');
    expect(statusClass('failed')).toBe('err');
    expect(statusClass('cancelled')).toBe('warn');
    expect(statusClass('downloading')).toBe('run');
  });
});
