import { describe, it, expect } from 'vitest';
import { textFilter, parseSearchEvent, applySearchEvent, pickSearch, failureText, parseStatusEvent, applyStatus, channelLevel, channelText, serverLevel, serverText, overallLevel, pct, formatBytes, parseDownloadEvent, applyEvent, newestFirst } from './format.js';

describe('pct', () => {
  it('computes percent', () => expect(pct({ received: 1, total: 4 })).toBe(25));
  it('0 for unknown size', () => expect(pct({ received: 5, total: 0 })).toBe(0));
  it('clamped to 100', () => expect(pct({ received: 9, total: 3 })).toBe(100));
});

describe('formatBytes', () => {
  it('Bytes', () => expect(formatBytes(512)).toBe('512 B'));
  it('MiB', () => expect(formatBytes(4 * 1024 * 1024)).toBe('4.0 MiB'));
  it('invalid', () => expect(formatBytes(-1)).toBe('–'));
});

describe('SSE events', () => {
  it('parses a valid event', () => expect(parseDownloadEvent('{"id":3}')).toEqual({ id: 3 }));
  it('null for broken JSON', () => expect(parseDownloadEvent('{x')).toBeNull());
  it('null without id', () => expect(parseDownloadEvent('{"a":1}')).toBeNull());
});

describe('store', () => {
  it('replaces by id and sorts newest first', () => {
    let s = applyEvent({}, { id: 1, status: 'queued' });
    s = applyEvent(s, { id: 2, status: 'queued' });
    s = applyEvent(s, { id: 1, status: 'done' });
    expect(newestFirst(s).map((d) => d.id)).toEqual([2, 1]);
    expect(s[1].status).toBe('done');
  });
});

import { parsePack, rankBots, connSummary, filterLog, logTime, isVideo, parseSize, fileExt, typeIcon, chipCounts, filterSort } from './format.js';

describe('result helpers', () => {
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
    expect(sample(b, 500, 3000).speed).toBe(0); // reset
    expect(sample(b, 9000, 2500)).toBe(b); // too soon: unchanged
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

describe('connection status', () => {
  const ch = (name, state, error = null) => ({ name, state, error });
  const srv = (state, channels, extra = {}) => ({ id: 'local', state, error: null, channels, reconnects: 0, ...extra });

  it('parseStatusEvent', () => {
    expect(parseStatusEvent('{"id":"a","channels":[]}')).toEqual({ id: 'a', channels: [] });
    expect(parseStatusEvent('{"id":1,"channels":[]}')).toBeNull();
    expect(parseStatusEvent('{"id":"a"}')).toBeNull();
    expect(parseStatusEvent('kaputt')).toBeNull();
  });

  it('applyStatus replaces per server without mutating', () => {
    const a = applyStatus({}, srv('connecting', []));
    const b = applyStatus(a, srv('connected', []));
    expect(a.local.state).toBe('connecting');
    expect(b.local.state).toBe('connected');
  });

  it('channelLevel/channelText', () => {
    expect(channelLevel(ch('#a', 'joined'))).toBe('ok');
    expect(channelLevel(ch('#a', 'pending'))).toBe('warn');
    expect(channelLevel(ch('#a', 'failed'))).toBe('err');
    expect(channelText(ch('#a', 'joined'))).toBe('joined');
    expect(channelText(ch('#a', 'failed', '474: Cannot join (+b)'))).toBe('error: 474: Cannot join (+b)');
  });

  it('serverLevel: the worst state wins', () => {
    expect(serverLevel(srv('connected', [ch('#a', 'joined'), ch('#b', 'joined')]))).toBe('ok');
    expect(serverLevel(srv('connected', [ch('#a', 'joined'), ch('#b', 'pending')]))).toBe('warn');
    expect(serverLevel(srv('connected', [ch('#a', 'joined'), ch('#b', 'failed', 'x')]))).toBe('err');
    expect(serverLevel(srv('connecting', []))).toBe('warn');
    expect(serverLevel(srv('disconnected', [ch('#a', 'failed')]))).toBe('err');
  });

  it('serverText with error and reconnects', () => {
    expect(serverText(srv('connected', []))).toBe('connected');
    expect(serverText(srv('disconnected', [], { error: 'connection refused' }))).toBe('disconnected: connection refused');
    expect(serverText(srv('connected', [], { reconnects: 2 }))).toBe('connected (2 retries)');
  });

  it('overallLevel', () => {
    expect(overallLevel({})).toBe('warn');
    const ok = srv('connected', [ch('#a', 'joined')]);
    expect(overallLevel({ a: ok })).toBe('ok');
    expect(overallLevel({ a: ok, b: srv('disconnected', []) })).toBe('err');
    expect(overallLevel({ a: ok, b: srv('connecting', []) })).toBe('warn');
  });
});

describe('live search', () => {
  const hit = (n, bot = 'Bot') => ({ server: 'local', channel: '#a', bot, pack: n, size: '1MB', name: `f${n}.mkv` });
  const ev = (id, state, added = [], errors = []) => ({ id, query: 'q', state, added, errors });

  it('parseSearchEvent', () => {
    expect(parseSearchEvent('{"id":1,"added":[]}')).toEqual({ id: 1, added: [] });
    expect(parseSearchEvent('{"id":"1","added":[]}')).toBeNull();
    expect(parseSearchEvent('{"id":1}')).toBeNull();
    expect(parseSearchEvent('x')).toBeNull();
  });

  it('results arrive one by one, without duplicates', () => {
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

  it('same pack number from another bot is a separate result', () => {
    const s = applySearchEvent(applySearchEvent({}, ev(1, 'running', [hit(1, 'A')])), ev(1, 'running', [hit(1, 'B')]));
    expect(s[1].results).toHaveLength(2);
  });

  it('snapshot event (all results at once) and errors are taken over', () => {
    const s = applySearchEvent({}, ev(3, 'done', [hit(1), hit(2)], [{ server: 'offline', error: 'not connected' }]));
    expect(s[3].results).toHaveLength(2);
    expect(failureText(s[3].errors[0])).toBe('offline: not connected');
  });

  it('several searches kept apart, pickSearch takes the selected or the newest', () => {
    let s = applySearchEvent({}, ev(1, 'done', [hit(1)]));
    s = applySearchEvent(s, ev(2, 'running'));
    expect(pickSearch(s, 1).id).toBe(1);
    expect(pickSearch(s, null).id).toBe(2);
    expect(pickSearch(s, 99).id).toBe(2);
    expect(pickSearch({}, null)).toBeNull();
  });
});

describe('text filter', () => {
  const r = (name, bot = 'Bot', channel = '#a', server = 'local') => ({ name, bot, channel, server, pack: 1, size: '1MB' });
  const list = [r('Big.Buck.Bunny.2008.mkv', 'MovieBot', '#movies'), r('Sintel.2010.mkv', 'MovieBot', '#movies'), r('Big.Band.mp3', 'MusicBot', '#music')];

  it('empty filter keeps everything (same list)', () => {
    expect(textFilter(list, '')).toBe(list);
    expect(textFilter(list, '   ')).toBe(list);
    expect(textFilter(list, undefined)).toBe(list);
  });
  it('all words must match, case-insensitive, . _ - count as spaces', () => {
    expect(textFilter(list, 'big').map((x) => x.name)).toEqual(['Big.Buck.Bunny.2008.mkv', 'Big.Band.mp3']);
    expect(textFilter(list, 'BIG buck')).toHaveLength(1);
    expect(textFilter(list, 'buck.bunny')).toHaveLength(1);
    expect(textFilter(list, 'zzz')).toHaveLength(0);
  });
  it('also matches bot and channel', () => {
    expect(textFilter(list, 'musicbot')).toHaveLength(1);
    expect(textFilter(list, '#movies')).toHaveLength(2);
    expect(textFilter(list, 'movies 2010')).toHaveLength(1);
  });
  it('truncated flag sticks once set', () => {
    let s = applySearchEvent({}, { id: 1, query: 'q', state: 'running', added: [], errors: [], truncated: true });
    s = applySearchEvent(s, { id: 1, query: 'q', state: 'done', added: [], errors: [] });
    expect(s[1].truncated).toBe(true);
  });
});

describe('isVideo', () => {
  it('knows the streamable containers', () => {
    for (const n of ['a.mp4', 'Film.2020.1080p.MKV', 'x.webm', 'a b.m4v', 'a.mov', 'a.ogv']) expect(isVideo(n), n).toBe(true);
    for (const n of ['a.exe', 'a.mkv.exe', 'song.mp3', 'a.avi', 'a.wmv', 'mkv', '', null, undefined]) expect(isVideo(n), String(n)).toBe(false);
  });
});

describe('IRC log helpers', () => {
  const L = [
    { seq: 1, ts: 0, dir: 'out', text: 'NICK me', chatter: false },
    { seq: 2, ts: 0, dir: 'in', text: ':NickServ!s@x NOTICE me :Nick xdcchub isn\'t registered.', chatter: false },
    { seq: 3, ts: 0, dir: 'in', text: ':a!b@c PRIVMSG #movies :hello', chatter: true },
  ];
  it('filters by text, case-insensitive, and hides channel talk on request', () => {
    expect(filterLog(L, {}).map((l) => l.seq)).toEqual([1, 2, 3]);
    expect(filterLog(L, { text: 'NICKSERV' }).map((l) => l.seq)).toEqual([2]);
    expect(filterLog(L, { text: '  #movies ' }).map((l) => l.seq)).toEqual([3]);
    expect(filterLog(L, { chatter: false }).map((l) => l.seq)).toEqual([1, 2]);
    expect(filterLog(L, { text: 'zzz' })).toEqual([]);
  });
  it('formats the time as HH:MM:SS', () => {
    expect(logTime(new Date(2026, 11, 19, 7, 5, 9).getTime())).toBe('07:05:09');
  });
});

describe('manual download helpers', () => {
  it('reads a pack number the way people type it', () => {
    for (const [i, n] of [['123', 123], ['#123', 123], [' # 7 ', 7], ['0042', 42]]) expect(parsePack(i), i).toBe(n);
    for (const bad of ['', ' ', '#', 'abc', '12a', '1 2', '-5', '0', '#0', '1.5', '99999999999', null, undefined]) expect(parsePack(bad), String(bad)).toBeNull();
  });
  it('puts bots from searches first, bot-like nicks next, everybody else last, without duplicates', () => {
    const users = [{ nick: 'alice', prefix: '' }, { nick: 'Zombie-Bot', prefix: '+' }, { nick: 'Known', prefix: '' }, { nick: '[PhQ]-ReQuests', prefix: '' }, { nick: 'bob', prefix: '@' }];
    const r = rankBots(users, ['known', 'Elsewhere']);
    expect(r.map((x) => x.nick)).toEqual(['known', 'Elsewhere', 'Zombie-Bot', '[PhQ]-ReQuests', 'alice', 'bob']);
    expect(r[0].label).toBe('from your searches');
    expect(r.find((x) => x.nick === 'bob').label).toBe('@');
    expect(rankBots([], [])).toEqual([]);
    expect(rankBots(['x', 'y'], []).map((x) => x.nick)).toEqual(['x', 'y']);
  });
  it('summarizes the connections in one line', () => {
    expect(connSummary({})).toBe('');
    const s = { a: { channels: [{ state: 'joined' }, { state: 'failed' }] }, b: { channels: [{ state: 'joined' }] } };
    expect(connSummary(s)).toBe('2 servers · 2/3 channels joined');
    expect(connSummary({ a: { channels: [] } })).toBe('1 server · 0/0 channels joined');
  });
});
