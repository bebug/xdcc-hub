import { describe, it, expect } from 'vitest';
import { parseSearchEvent, applySearchEvent, pickSearch, failureText, parseStatusEvent, applyStatus, channelLevel, channelText, serverLevel, serverText, overallLevel, pct, formatBytes, parseDownloadEvent, applyEvent, newestFirst } from './format.js';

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

describe('Verbindungsstatus', () => {
  const ch = (name, state, error = null) => ({ name, state, error });
  const srv = (state, channels, extra = {}) => ({ id: 'local', state, error: null, channels, reconnects: 0, ...extra });

  it('parseStatusEvent', () => {
    expect(parseStatusEvent('{"id":"a","channels":[]}')).toEqual({ id: 'a', channels: [] });
    expect(parseStatusEvent('{"id":1,"channels":[]}')).toBeNull();
    expect(parseStatusEvent('{"id":"a"}')).toBeNull();
    expect(parseStatusEvent('kaputt')).toBeNull();
  });

  it('applyStatus ersetzt pro Server, ohne zu mutieren', () => {
    const a = applyStatus({}, srv('connecting', []));
    const b = applyStatus(a, srv('connected', []));
    expect(a.local.state).toBe('connecting');
    expect(b.local.state).toBe('connected');
  });

  it('channelLevel/channelText', () => {
    expect(channelLevel(ch('#a', 'joined'))).toBe('ok');
    expect(channelLevel(ch('#a', 'pending'))).toBe('warn');
    expect(channelLevel(ch('#a', 'failed'))).toBe('err');
    expect(channelText(ch('#a', 'joined'))).toBe('verbunden');
    expect(channelText(ch('#a', 'failed', '474: Cannot join (+b)'))).toBe('Fehler: 474: Cannot join (+b)');
  });

  it('serverLevel: schlechtester Zustand gewinnt', () => {
    expect(serverLevel(srv('connected', [ch('#a', 'joined'), ch('#b', 'joined')]))).toBe('ok');
    expect(serverLevel(srv('connected', [ch('#a', 'joined'), ch('#b', 'pending')]))).toBe('warn');
    expect(serverLevel(srv('connected', [ch('#a', 'joined'), ch('#b', 'failed', 'x')]))).toBe('err');
    expect(serverLevel(srv('connecting', []))).toBe('warn');
    expect(serverLevel(srv('disconnected', [ch('#a', 'failed')]))).toBe('err');
  });

  it('serverText mit Fehler und Reconnects', () => {
    expect(serverText(srv('connected', []))).toBe('verbunden');
    expect(serverText(srv('disconnected', [], { error: 'connection refused' }))).toBe('getrennt: connection refused');
    expect(serverText(srv('connected', [], { reconnects: 2 }))).toBe('verbunden (2 Wiederholungen)');
  });

  it('overallLevel', () => {
    expect(overallLevel({})).toBe('warn');
    const ok = srv('connected', [ch('#a', 'joined')]);
    expect(overallLevel({ a: ok })).toBe('ok');
    expect(overallLevel({ a: ok, b: srv('disconnected', []) })).toBe('err');
    expect(overallLevel({ a: ok, b: srv('connecting', []) })).toBe('warn');
  });
});

describe('Live-Suche', () => {
  const hit = (n, bot = 'Bot') => ({ server: 'local', channel: '#a', bot, pack: n, size: '1MB', name: `f${n}.mkv` });
  const ev = (id, state, added = [], errors = []) => ({ id, query: 'q', state, added, errors });

  it('parseSearchEvent', () => {
    expect(parseSearchEvent('{"id":1,"added":[]}')).toEqual({ id: 1, added: [] });
    expect(parseSearchEvent('{"id":"1","added":[]}')).toBeNull();
    expect(parseSearchEvent('{"id":1}')).toBeNull();
    expect(parseSearchEvent('x')).toBeNull();
  });

  it('Treffer kommen nach und nach, ohne Duplikate', () => {
    let s = applySearchEvent({}, ev(1, 'running'));
    expect(s[1].results).toEqual([]);
    s = applySearchEvent(s, ev(1, 'running', [hit(1)]));
    s = applySearchEvent(s, ev(1, 'running', [hit(2), hit(1)]));
    expect(s[1].results.map((r) => r.pack)).toEqual([1, 2]);
    expect(s[1].state).toBe('running');
    s = applySearchEvent(s, ev(1, 'done'));
    expect(s[1].state).toBe('done');
    expect(s[1].results).toHaveLength(2);
  });

  it('gleiche Pack-Nummer von anderem Bot ist ein eigener Treffer', () => {
    const s = applySearchEvent(applySearchEvent({}, ev(1, 'running', [hit(1, 'A')])), ev(1, 'running', [hit(1, 'B')]));
    expect(s[1].results).toHaveLength(2);
  });

  it('Snapshot-Event (alle Treffer auf einmal) und Fehler werden übernommen', () => {
    const s = applySearchEvent({}, ev(3, 'done', [hit(1), hit(2)], [{ server: 'offline', error: 'not connected' }]));
    expect(s[3].results).toHaveLength(2);
    expect(failureText(s[3].errors[0])).toBe('offline: not connected');
  });

  it('mehrere Suchen getrennt, pickSearch nimmt gewählte oder neueste', () => {
    let s = applySearchEvent({}, ev(1, 'done', [hit(1)]));
    s = applySearchEvent(s, ev(2, 'running'));
    expect(pickSearch(s, 1).id).toBe(1);
    expect(pickSearch(s, null).id).toBe(2);
    expect(pickSearch(s, 99).id).toBe(2);
    expect(pickSearch({}, null)).toBeNull();
  });
});
