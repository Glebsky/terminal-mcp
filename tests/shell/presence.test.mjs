// SPEC-012 AC12 (R2c, the screen's side): the model that turns a monitor snapshot into the "who is
// connected" block. It is a module without JSX, loaded here as it is. A status comes only from what
// the server observed; a snapshot without the field, a stale one or none gives "no data", never a guess.
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs/promises';

const { presenceView, STALE_AFTER_MS, PRESENCE_KEYS } = await import('../../desktop/src/renderer/components/presenceModel.ts');
const dictionaries = {
  en: (await import('../../desktop/src/renderer/i18n/en.ts')).en,
  uk: (await import('../../desktop/src/renderer/i18n/uk.ts')).uk,
  ru: (await import('../../desktop/src/renderer/i18n/ru.ts')).ru,
};

const NOW = 1_800_000_000_000;
const base = { received: 0, sent: 0, totalReceived: 0, totalSent: 0, totalRequests: 0, activeRequests: 0, activeSse: 0, activeHttp: 0, recentClients: [], operations: [] };
const snapshot = (presence, age = 500) => ({ ...base, sampledAt: NOW - age, ...(presence === undefined ? {} : { presence }) });
const row = (state, more = {}) => ({ name: 'Cursor', transport: state === 'connected' || state === 'disconnected' ? 'legacy-sse' : 'stateless-http', state, sessions: state === 'connected' ? 1 : 0, requests: 2, lastSeen: NOW - 1000, ...more });
const view = (snap, more = {}) => presenceView({ snapshot: snap, monitoring: true, running: true, now: NOW, ...more });

test('every status of the R2c table comes from the row the server sent', () => {
  const seen = view(snapshot([row('seen'), row('disconnected'), row('requesting'), row('connected')]));
  assert.equal(seen.kind, 'rows');
  // What is alive now comes first, history after it.
  assert.deepEqual(seen.lines.map((line) => line.status), ['connected', 'requesting', 'seen', 'disconnected']);
  assert.deepEqual(seen.lines.map((line) => line.statusKey), ['presence.status.connected', 'presence.status.requesting', 'presence.status.seen', 'presence.status.disconnected']);
  // Never colour alone: each status has its own mark beside its text.
  assert.equal(new Set(seen.lines.map((line) => line.mark)).size, 4);
  assert.deepEqual(seen.lines[0], { key: seen.lines[0].key, name: 'Cursor', transport: 'legacy-sse', status: 'connected', statusKey: 'presence.status.connected', mark: seen.lines[0].mark, sessions: 1, requests: 2, lastSeen: NOW - 1000 });
  assert.equal(new Set(seen.lines.map((line) => line.key)).size, 4, 'two rows of one name keep keys of their own');
});

test('a client without a known name stays unnamed, and two rows of one name stay two', () => {
  const seen = view(snapshot([row('connected', { name: null }), row('connected', { name: '' }), row('connected'), row('connected')]));
  assert.deepEqual(seen.lines.map((line) => line.name), [null, null, 'Cursor', 'Cursor']);
});

test('nobody connected is an answer of its own: rows, and none of them', () => {
  assert.deepEqual(view(snapshot([])), { kind: 'rows', lines: [] });
});

test('a snapshot of the TS server, which has no presence field, gives no data and keeps its history', () => {
  const old = { ...snapshot(undefined), recentClients: [{ client: 'Cursor · 127.0.0.1', operation: 'tools/list', lastSeen: new Date(NOW).toISOString(), requests: 3 }] };
  assert.deepEqual(view(old), { kind: 'noData' });
  assert.equal(old.recentClients.length, 1, 'the model does not touch the history');
  assert.deepEqual(view(snapshot('connected')), { kind: 'noData' }, 'a field of a wrong shape is not believed');
});

test('no snapshot, or one older than the limit, gives no data instead of the last known state', () => {
  assert.deepEqual(view(null), { kind: 'noData' });
  const rows = [row('connected')];
  assert.equal(view(snapshot(rows, STALE_AFTER_MS)).kind, 'rows');
  assert.deepEqual(view(snapshot(rows, STALE_AFTER_MS + 1)), { kind: 'noData' });
  assert.equal(STALE_AFTER_MS, 3000);
});

test('monitoring off and a stopped server are said as such, whatever the last snapshot held', () => {
  const rows = snapshot([row('connected')]);
  assert.deepEqual(view(rows, { monitoring: false }), { kind: 'off' });
  assert.deepEqual(view(rows, { running: false }), { kind: 'stopped' });
  assert.deepEqual(view(rows, { monitoring: false, running: false }), { kind: 'off' });
});

test('rows the model does not understand are left out, not shown as something else', () => {
  const seen = view(snapshot([row('online'), { ...row('connected'), transport: 'carrier-pigeon' }, null, 'text', row('seen', { sessions: -1, requests: 'many', lastSeen: 'yesterday' })]));
  assert.equal(seen.lines.length, 1);
  assert.deepEqual({ ...seen.lines[0], key: 0, mark: 0 }, { key: 0, name: 'Cursor', transport: 'stateless-http', status: 'seen', statusKey: 'presence.status.seen', mark: 0, sessions: 0, requests: 0, lastSeen: null });
});

test('every text of the block exists in all three dictionaries, and they have the same keys', async () => {
  const used = new Set(PRESENCE_KEYS);
  for (const file of ['PresenceBlock.tsx', 'presenceModel.ts']) {
    const source = await fs.readFile(new URL(`../../desktop/src/renderer/components/${file}`, import.meta.url), 'utf8');
    for (const found of source.matchAll(/["'`](presence\.[A-Za-z.]+)["'`]/g)) used.add(found[1]);
  }
  assert.ok(used.size >= 15, 'the keys of the block were found');
  for (const [language, dictionary] of Object.entries(dictionaries)) {
    for (const key of used) assert.ok(typeof dictionary[key] === 'string' && dictionary[key].length > 0, `${language} has no text for ${key}`);
    assert.deepEqual(Object.keys(dictionary).sort(), Object.keys(dictionaries.en).sort(), `${language} has other keys than en`);
  }
  // Plural forms: en has two, uk and ru three.
  assert.equal(dictionaries.en['presence.sessions'].split('|').length, 2);
  assert.equal(dictionaries.ru['presence.sessions'].split('|').length, 3);
  assert.equal(dictionaries.uk['presence.sessions'].split('|').length, 3);
});

test('the block computes nothing by a clock of its own except that the snapshots stopped', async () => {
  const model = await fs.readFile(new URL('../../desktop/src/renderer/components/presenceModel.ts', import.meta.url), 'utf8');
  assert.doesNotMatch(model, /Date\.now|setInterval|setTimeout|from "react"/, 'the model takes the time it is given');
  const block = await fs.readFile(new URL('../../desktop/src/renderer/components/PresenceBlock.tsx', import.meta.url), 'utf8');
  assert.doesNotMatch(block, /setInterval/);
  assert.equal((block.match(/setTimeout/g) ?? []).length, 1, 'one timer: the one that notices stale snapshots');
});
