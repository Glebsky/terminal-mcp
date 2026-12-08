// SPEC-012 AC11 (R2c, the server's side): the native binary reports who is connected in the optional
// `presence` field of monitor:snapshot. Two clients take part, one on the legacy event stream and one
// on stateless /mcp; the snapshots are read from the control pipe, as the desktop manager reads them.
import test from 'node:test';
import assert from 'node:assert/strict';
import { start, request, openStream } from './_native.mjs';

const latest = '2025-11-25';
const delay = ms => new Promise(resolve => setTimeout(resolve, ms));
let seq = 5000;

const snapshots = s => s.events().filter(e => e.type === 'monitor:snapshot').map(e => e.snapshot);
/** The rows of the first snapshot taken after now that satisfies `fits`. */
async function presence(s, fits = () => true, what = 'the expected presence') {
  const seen = snapshots(s).length;
  for (const until = Date.now() + 6000; Date.now() < until; await delay(100)) {
    const fresh = snapshots(s).slice(seen).find(snapshot => fits(snapshot.presence));
    if (fresh) return fresh.presence;
  }
  assert.fail(`Did not observe ${what}; the last rows were ${JSON.stringify(snapshots(s).at(-1)?.presence)}`);
}
async function openSession(t, s, name) {
  const stream = await openStream(s);
  t.after(() => stream.close());
  assert.equal(stream.status, 200);
  const endpoint = (await stream.wait(() => true, 4000, 'endpoint event')).data;
  if (name !== undefined) {
    const id = ++seq;
    const params = { protocolVersion: latest, capabilities: {}, clientInfo: { name, version: '1' } };
    assert.equal((await request(s, endpoint, { body: { jsonrpc: '2.0', id, method: 'initialize', params } })).status, 202);
    await stream.message(id);
  }
  return { stream, endpoint, id: endpoint.split('=')[1] };
}
const stateless = (s, method, params = {}, options = {}) => request(s, '/mcp', { body: { jsonrpc: '2.0', id: ++seq, method, params }, ...options });
const shape = rows => rows.map(({ name, transport, state, sessions }) => ({ name, transport, state, sessions }));

test('nobody is reported before a client comes, and a refused or local request changes nothing', async t => {
  const s = await start(t);
  assert.deepEqual(await presence(s), []);
  assert.equal((await stateless(s, 'tools/list', {}, { auth: false })).status, 401);
  assert.equal((await request(s, '/health')).status, 200);
  assert.equal((await openStream(s, { auth: false })).status, 401);
  assert.deepEqual(await presence(s), []);
  const snapshot = snapshots(s).at(-1);
  assert.deepEqual(snapshot.recentClients, [], 'the earlier fields of a snapshot stay');
  assert.equal(typeof snapshot.sampledAt, 'number');
});

test('an open event stream is connected; a stateless call is only seen afterwards', async t => {
  const s = await start(t);
  const before = Date.now();
  const session = await openSession(t, s, 'cursor');
  const call = await stateless(s, 'initialize', { protocolVersion: latest, capabilities: {}, clientInfo: { name: 'codex', version: '1' } });
  assert.equal(call.status, 200);
  const rows = await presence(s, found => found.length === 2, 'a stream and a stateless caller');
  assert.deepEqual(shape(rows), [
    { name: 'Cursor', transport: 'legacy-sse', state: 'connected', sessions: 1 },
    { name: 'Codex', transport: 'stateless-http', state: 'seen', sessions: 0 },
  ]);
  assert.equal(rows[0].requests, 1);
  assert.equal(rows[1].requests, 1);
  for (const row of rows) assert.ok(row.lastSeen >= before - 1000 && row.lastSeen <= Date.now() + 1000, 'the time of the last confirmed contact');
  // A request of a stateless revision that never said initialize and gives no name: a row without a name.
  assert.equal((await stateless(s, 'tools/list')).status, 200);
  const more = await presence(s, found => found.length === 3, 'the caller without a name');
  assert.deepEqual(shape(more)[2], { name: null, transport: 'stateless-http', state: 'seen', sessions: 0 });
  // A name the server does not know is not passed on: it would be the caller's own text.
  const stranger = await openSession(t, s, 'someone <script>');
  const all = await presence(s, found => found.length === 4, 'the stream with an unknown name');
  assert.equal(all.find(row => row.transport === 'legacy-sse' && row.name === null)?.state, 'connected');
  // Nothing that opens a door leaves the server.
  const text = JSON.stringify(snapshots(s));
  for (const secret of [s.key, session.id, stranger.id, 'sessionId', 'someone']) assert.ok(!text.includes(secret), `a snapshot holds ${secret}`);
  assert.deepEqual(Object.keys(all[0]).sort(), ['lastSeen', 'name', 'requests', 'sessions', 'state', 'transport']);
});

test('two streams of one name stay two rows; closing one leaves the other connected, closing the last disconnects', async t => {
  const s = await start(t);
  const first = await openSession(t, s, 'cursor');
  const second = await openSession(t, s, 'cursor');
  const both = await presence(s, found => found.length === 2 && found.every(row => row.name === 'Cursor'), 'two rows of one name');
  assert.deepEqual(both.map(row => row.state), ['connected', 'connected']);
  await first.stream.close();
  const one = await presence(s, found => found.some(row => row.state === 'disconnected'), 'the closed stream');
  assert.deepEqual(shape(one), [
    { name: 'Cursor', transport: 'legacy-sse', state: 'disconnected', sessions: 0 },
    { name: 'Cursor', transport: 'legacy-sse', state: 'connected', sessions: 1 },
  ]);
  assert.equal(snapshots(s).at(-1).activeSse, 1);
  await second.stream.close();
  const none = await presence(s, found => found.every(row => row.state === 'disconnected'), 'both streams closed');
  assert.equal(none.length, 2);
  // Coming back is a new observation: connected again, and the history stays history.
  await openSession(t, s, 'cursor');
  const again = await presence(s, found => found.length === 3, 'the stream that came back');
  assert.deepEqual(again.map(row => row.state), ['disconnected', 'disconnected', 'connected']);
});

test('switching the monitor off and on keeps no history and invents no state', async t => {
  const s = await start(t);
  const kept = await openSession(t, s, 'cursor');
  const gone = await openSession(t, s, 'codex');
  assert.equal((await stateless(s, 'tools/list')).status, 200);
  await gone.stream.close();
  await presence(s, found => found.length === 3 && found.some(row => row.state === 'disconnected'), 'history before the switch');
  s.child.stdin.write('{"type":"monitor:set","enabled":false}\n');
  await delay(300);
  const quiet = snapshots(s).length;
  await delay(1500);
  assert.ok(snapshots(s).length <= quiet + 1, 'no snapshots while monitoring is off');
  s.child.stdin.write('{"type":"monitor:set","enabled":true}\n');
  const rows = await presence(s, found => found.length === 1, 'only what is still observed');
  assert.deepEqual(shape(rows), [{ name: 'Cursor', transport: 'legacy-sse', state: 'connected', sessions: 1 }]);
  assert.ok(kept.stream.ended === false);
});
