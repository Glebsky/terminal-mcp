// SPEC-011 R2b. The legacy HTTP+SSE pair (GET /sse + POST /messages) of the native binary we just started.
// Reference behavior: src/server.ts with the locked TS SDK. Requests go only to that child on loopback.
import test from 'node:test';
import assert from 'node:assert/strict';
import { randomUUID } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import { start, request, openStream, within, reserve, release, nativeCatalog } from './_native.mjs';

const jsonFile = async p => JSON.parse(await readFile(new URL(p, import.meta.url), 'utf8'));
const reference = (await jsonFile('../../contracts/tools.json')).find(t => t.name === 'workspace_get_cwd');
const version = (await jsonFile('../../package.json')).version;
const name = 'notion-terminal-files', latest = '2025-11-25';
const clientInfo = { name: 'legacy-fixture', version: '1' };
const endpointShape = /^\/messages\?sessionId=[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;
const gone = { error: 'SSE session not found or expired' };
const delay = ms => new Promise(resolve => setTimeout(resolve, ms));
let seq = 1000;

async function open(t, s, options) {
  const stream = await openStream(s, options);
  t.after(() => stream.close());
  assert.equal(stream.status, 200, 'GET /sse must open an event stream');
  const first = await stream.wait(() => true, 4000, 'endpoint event');
  assert.equal(first.event, 'endpoint');
  assert.match(first.data, endpointShape);
  return { stream, endpoint: first.data, id: first.data.split('=')[1] };
}
const send = (s, endpoint, body, options = {}) => request(s, endpoint, { body, ...options });
async function rpc(s, session, method, params = {}) {
  const id = ++seq;
  const accepted = await send(s, session.endpoint, { jsonrpc: '2.0', id, method, params });
  assert.equal(accepted.status, 202);
  assert.equal(accepted.data, 'Accepted'); // The answer travels on the stream, never in the POST response.
  return session.stream.message(id);
}
async function handshake(s, session, rev = latest, info = clientInfo) {
  const init = await rpc(s, session, 'initialize', { protocolVersion: rev, capabilities: {}, clientInfo: info });
  assert.equal(init.result.serverInfo.name, name);
  assert.equal(init.result.serverInfo.version, version);
  const ack = await send(s, session.endpoint, { jsonrpc: '2.0', method: 'notifications/initialized' });
  assert.equal(ack.status, 202);
  return init.result;
}
function assertWorkspace(call, root) {
  assert.notEqual(call.isError, true);
  assert.equal(call.content.length, 1);
  assert.equal(call.content[0].type, 'text');
  assert.deepEqual(JSON.parse(call.content[0].text), { cwd: root, files_root: root });
}
const getCwd = (s, session) => rpc(s, session, 'tools/call', { name: reference.name, arguments: {} });

test('B1/B2: endpoint event first; a POST is only accepted and its reply arrives on the stream', async t => {
  const s = await start(t);
  const session = await open(t, s);
  assert.match(session.stream.headers['content-type'], /^text\/event-stream\b/);
  assert.equal(session.stream.headers['cache-control'], 'no-cache, no-transform');
  assert.equal((await handshake(s, session)).protocolVersion, latest);
  assert.deepEqual((await rpc(s, session, 'tools/list')).result.tools, nativeCatalog());
  assertWorkspace((await getCwd(s, session)).result, s.root);
  assert.equal((await rpc(s, session, 'fixture/unknown-method')).error.code, -32601);
  // Framing as the TS SDK writes it: one endpoint event, then only message events with single-line JSON.
  const blocks = session.stream.text.split('\n\n').filter(Boolean);
  assert.equal(blocks[0], 'event: endpoint\ndata: ' + session.endpoint);
  assert.equal(blocks.length, 5);
  for (const block of blocks.slice(1)) assert.match(block, /^event: message\ndata: \{.*\}$/);
});

test('B3: sessions are isolated; a missing, unknown or closed session answers 404', async t => {
  const s = await start(t);
  const a = await open(t, s), b = await open(t, s);
  assert.notEqual(a.id, b.id);
  await handshake(s, a);
  await handshake(s, b);
  const quiet = b.stream.events.length;
  assert.deepEqual((await rpc(s, a, 'tools/list')).result.tools, nativeCatalog());
  await delay(300);
  assert.equal(b.stream.events.length, quiet, 'a reply leaked into another session');
  const ping = { jsonrpc: '2.0', id: ++seq, method: 'ping' };
  // A repeated parameter names no single session. The TS route throws on it; here it is simply not found.
  for (const route of ['/messages', '/messages?sessionId=', '/messages?sessionId=' + randomUUID(),
    `/messages?sessionId=${a.id}&sessionId=${a.id}`]) {
    const refused = await send(s, route, ping);
    assert.equal(refused.status, 404, route);
    assert.match(refused.headers['content-type'], /^application\/json\b/);
    assert.deepEqual(JSON.parse(refused.data), gone);
  }
  await a.stream.close();
  let retired;
  for (const until = Date.now() + 3000; Date.now() < until; await delay(40)) {
    retired = await send(s, a.endpoint, ping);
    if (retired.status === 404) break;
  }
  assert.equal(retired.status, 404, 'a closed stream must retire its session');
  assert.deepEqual(JSON.parse(retired.data), gone);
  assertWorkspace((await getCwd(s, b)).result, s.root); // The neighbour is unaffected.
});

test('B4: the locked TS SDK SSE client lists and calls the tool on the Rust server', async t => {
  const { connect, toolContract } = await import('../conformance/_client.mjs');
  const s = await start(t), client = await connect(s, 'sse');
  try {
    assert.deepEqual(await toolContract(client), nativeCatalog(true));
    assertWorkspace(await client.callTool({ name: reference.name, arguments: {} }), s.root);
  } finally { await client.close(); }
  assert.equal((await request(s, '/health', { auth: false })).status, 200);
});

test('B5: refusals match the TS contract; a session id is not a credential; refused input leaves the session usable', async t => {
  const s = await start(t);
  const challenge = 'Bearer realm="notion-terminal-mcp"';
  const anonymous = await request(s, '/sse', { auth: false });
  assert.equal(anonymous.status, 401);
  assert.equal(anonymous.headers['www-authenticate'], challenge);
  assert.deepEqual(JSON.parse(anonymous.data), { error: 'Unauthorized' });
  const wrong = await request(s, '/sse', { headers: { Authorization: 'Bearer fixture-wrong-key' } });
  assert.equal(wrong.status, 401);
  assert.equal(wrong.headers['www-authenticate'], challenge);
  assert.deepEqual(JSON.parse(wrong.data), { error: 'Unauthorized' });
  const host = await request(s, '/sse', { headers: { Host: 'untrusted.invalid' } });
  assert.equal(host.status, 421);
  assert.deepEqual(JSON.parse(host.data), { error: 'Host header is not allowed' });
  const origin = await request(s, '/sse', { headers: { Origin: 'https://other.invalid' } });
  assert.equal(origin.status, 403);
  assert.deepEqual(JSON.parse(origin.data), { error: 'Origin is not allowed' });

  const session = await open(t, s, { auth: false, headers: { 'X-API-Key': s.key } });
  const init = { jsonrpc: '2.0', id: ++seq, method: 'initialize', params: { protocolVersion: latest, capabilities: {}, clientInfo } };
  // The same gate answers on the message route, with the same bodies and challenge as on the stream route.
  for (const [options, status, body, header] of [
    [{ auth: false }, 401, { error: 'Unauthorized' }, challenge],
    [{ headers: { Authorization: 'Bearer fixture-wrong-key' } }, 401, { error: 'Unauthorized' }, challenge],
    [{ headers: { Host: 'untrusted.invalid' } }, 421, { error: 'Host header is not allowed' }, undefined],
    [{ headers: { Origin: 'https://other.invalid' } }, 403, { error: 'Origin is not allowed' }, undefined],
  ]) {
    const refused = await send(s, session.endpoint, init, options);
    assert.equal(refused.status, status, 'knowing a session id must not replace the gate: ' + JSON.stringify(options));
    assert.deepEqual(JSON.parse(refused.data), body);
    assert.equal(refused.headers['www-authenticate'], header);
  }
  const marker = 'never-echo-fixture-input';
  for (const options of [
    { body: init, headers: { 'Content-Type': 'text/plain' } },
    { raw: '{"jsonrpc":"2.0","id":1,"method":"' + marker },
    { raw: '[]' },
    { body: { jsonrpc: '1.0', id: 1, method: marker } },
  ]) {
    const refused = await request(s, session.endpoint, options);
    assert.equal(refused.status, 400, JSON.stringify(options));
    assert.ok(!refused.data.includes(marker), 'a refusal must not echo client input');
  }
  await delay(200);
  assert.equal(session.stream.events.length, 1, 'refused input must not reach the session');
  assert.equal((await handshake(s, session)).protocolVersion, latest);
  const ping = { jsonrpc: '2.0', id: ++seq, method: 'ping' };
  const viaHeader = await send(s, session.endpoint, ping, { auth: false, headers: { 'X-API-Key': s.key } });
  assert.equal(viaHeader.status, 202, 'X-API-Key is accepted on the message route as well');
  assert.deepEqual((await session.stream.message(ping.id)).result, {});
});

test('B10: a client that speaks an older revision is answered in that revision', async t => {
  const s = await start(t);
  for (const rev of ['2024-11-05', '2025-03-26', '2025-06-18', latest]) {
    const session = await open(t, s);
    assert.equal((await handshake(s, session, rev)).protocolVersion, rev);
    assertWorkspace((await getCwd(s, session)).result, s.root);
    await session.stream.close();
  }
  const unknown = await open(t, s);
  assert.equal((await handshake(s, unknown, '1999-01-01')).protocolVersion, latest); // As the TS SDK: its latest.
  // The same list serves /mcp, so an older Streamable HTTP client is not pushed to a revision it may not know.
  const direct = await request(s, '/mcp', { body: { jsonrpc: '2.0', id: ++seq, method: 'initialize',
    params: { protocolVersion: '2025-06-18', capabilities: {}, clientInfo } } });
  assert.equal(direct.status, 200);
  assert.equal(JSON.parse(direct.data).result.protocolVersion, '2025-06-18');
});

test('B7: the monitor reports open streams, measured stream bytes and legacy activity without private text', { timeout: 30000 }, async t => {
  const s = await start(t);
  const frames = () => s.events().filter(e => e.type === 'monitor:snapshot').map(e => e.snapshot);
  async function next(after, predicate, what) {
    const until = Date.now() + 4500;
    do { const found = frames().slice(after).find(predicate); if (found) return found; await delay(20); } while (Date.now() < until);
    assert.fail('Expected a new monitor snapshot: ' + what);
  }
  const toggle = enabled => s.child.stdin.write(JSON.stringify({ type: 'monitor:set', enabled }) + '\n');
  const total = (from, operation, field) => frames().slice(from).flatMap(x => x.operations)
    .filter(x => x.operation === operation).reduce((n, x) => n + x[field], 0);
  const size = body => Buffer.byteLength(JSON.stringify(body));

  assert.equal((await request(s, '/sse', { auth: false })).status, 401);
  const idle = await next(frames().length, x => x.totalRequests === 0, 'a refused stream is not counted');
  assert.equal(idle.activeSse, 0);
  assert.equal(idle.activeRequests, 0);

  const mark = frames().length;
  const session = await open(t, s);
  const post = async body => {
    assert.equal((await send(s, session.endpoint, body)).status, 202);
    return session.stream.message(body.id);
  };
  const opened = await next(mark, x => x.activeSse === 1, 'one open stream');
  assert.equal(opened.totalRequests, 1);
  assert.equal(opened.activeHttp, 0);
  assert.equal(opened.activeRequests, 1);
  assert.deepEqual(opened.recentClients, []); // An open stream is a count, not a claimed identity.

  const init = { jsonrpc: '2.0', id: ++seq, method: 'initialize',
    params: { protocolVersion: latest, capabilities: {}, clientInfo: { name: 'Cursor', version: '1' } } };
  await post(init);
  const hello = await next(mark, x => x.lastActivity?.operation === 'initialize', 'initialize seen on the legacy route');
  assert.equal(hello.lastActivity.transport, 'legacy-sse');
  assert.equal(hello.lastActivity.declaredClient, 'Cursor');
  assert.equal(hello.lastActivity.state, 'seen');
  const call = { jsonrpc: '2.0', id: ++seq, method: 'tools/call',
    params: { name: reference.name, arguments: {}, _meta: { 'test/private': 'never-emit-fixture-payload' } } };
  assertWorkspace((await post(call)).result, s.root);
  const settled = await next(mark, x => x.totalRequests === 3 && x.totalSent === session.stream.bytes + 16,
    'the stream bytes plus two accepted posts');
  assert.equal(settled.totalReceived, size(init) + size(call));
  assert.equal(settled.activeSse, 1);
  assert.equal(settled.activeHttp, 0);
  assert.equal(settled.activeRequests, 1);
  assert.equal(settled.lastActivity.operation, reference.name);
  assert.equal(settled.lastActivity.transport, 'legacy-sse');
  // Same accounting as the TS monitor: frames written to the stream belong to GET /sse, a POST sends only `Accepted`.
  assert.equal(total(mark, 'GET /sse', 'sent'), session.stream.bytes);
  assert.equal(total(mark, 'GET /sse', 'received'), 0);
  assert.equal(total(mark, 'initialize', 'received'), size(init));
  assert.equal(total(mark, 'initialize', 'sent'), 8);
  assert.equal(total(mark, reference.name, 'received'), size(call));
  assert.equal(total(mark, reference.name, 'sent'), 8);

  // The gate refuses before anything is measured. An authorized message that the route itself refuses is
  // traffic, as in the TS monitor, but it is never activity.
  const ping = { jsonrpc: '2.0', id: ++seq, method: 'ping' };
  assert.equal((await send(s, session.endpoint, ping, { auth: false })).status, 401);
  assert.equal((await send(s, session.endpoint, ping, { headers: { Authorization: 'Bearer fixture-wrong-key' } })).status, 401);
  assert.equal((await send(s, session.endpoint, ping, { headers: { Host: 'untrusted.invalid' } })).status, 421);
  assert.equal((await send(s, session.endpoint, ping, { headers: { Origin: 'https://other.invalid' } })).status, 403);
  const lost = await send(s, '/messages?sessionId=' + randomUUID(), ping);
  assert.equal(lost.status, 404);
  const refusals = await next(mark, x => x.totalRequests === 4 && x.activeHttp === 0, 'four gate refusals are not counted, the authorized one is');
  assert.equal(refusals.totalReceived, size(init) + size(call) + size(ping));
  assert.equal(refusals.totalSent, session.stream.bytes + 16 + Buffer.byteLength(lost.data));
  assert.equal(refusals.lastActivity.operation, reference.name, 'a refused message is not activity');
  assert.equal(total(mark, 'ping', 'received'), size(ping));
  assert.equal(total(mark, 'ping', 'sent'), Buffer.byteLength(lost.data));

  // The same rule for input the server does not read as a message: authorized, so counted with its real size
  // under the route itself (the TS monitor labels a body without a method the same way); refused, so never activity.
  const quiet = session.stream.events.length;
  const truncated = '{"jsonrpc":"2.0","id":9001,"method":"';
  const garbled = await request(s, session.endpoint, { raw: truncated, headers: { 'Content-Type': 'application/json' } });
  assert.equal(garbled.status, 400);
  const plain = await send(s, session.endpoint, ping, { headers: { 'Content-Type': 'text/plain' } });
  assert.equal(plain.status, 400);
  const stray = await request(s, '/mcp', { raw: truncated, headers: { 'Content-Type': 'application/json' } });
  assert.ok(stray.status >= 400 && stray.status < 500, 'the Streamable HTTP route refuses the same input');
  const unread = await next(mark, x => x.totalRequests === 7 && x.activeHttp === 0, 'three more authorized refusals are counted');
  assert.equal(unread.totalReceived, refusals.totalReceived + 2 * Buffer.byteLength(truncated) + size(ping));
  assert.equal(unread.lastActivity.operation, reference.name, 'refused input is not activity');
  assert.equal(total(mark, 'POST /messages', 'received'), Buffer.byteLength(truncated) + size(ping));
  assert.equal(total(mark, 'POST /messages', 'sent'), Buffer.byteLength(garbled.data) + Buffer.byteLength(plain.data));
  assert.equal(total(mark, 'POST /mcp', 'received'), Buffer.byteLength(truncated));
  assert.equal(total(mark, 'ping', 'received'), size(ping), 'a body that was not read as a message is not labelled by its claimed method');
  assert.equal(session.stream.events.length, quiet, 'refused input never reaches the stream');

  toggle(false);
  await delay(1200);
  const paused = frames().length;
  await post({ jsonrpc: '2.0', id: ++seq, method: 'tools/list', params: {} });
  await delay(1250);
  assert.equal(frames().length, paused, 'a paused monitor is silent while the stream keeps working');
  toggle(true);
  const resumed = await next(paused, x => x.totalRequests === 0, 'resume starts a new window');
  assert.equal(resumed.activeSse, 1, 'a stream that is still open survives a monitoring toggle');
  assert.equal(resumed.totalSent, 0);
  assert.equal(resumed.totalReceived, 0);
  assert.equal(resumed.lastActivity, null);
  const window = frames().length, before = session.stream.bytes;
  assertWorkspace((await post({ ...call, id: ++seq })).result, s.root);
  const counted = await next(window, x => x.totalRequests === 1 && x.totalSent === session.stream.bytes - before + 8,
    'frames of an already open stream are measured in the new window');
  assert.equal(counted.activeSse, 1);

  const closing = frames().length;
  await session.stream.close();
  const closed = await next(closing, x => x.activeSse === 0, 'a closed stream leaves the live count');
  assert.equal(closed.activeRequests, 0);
  const emitted = JSON.stringify(frames()), scratch = s.root.split(/[\\/]/).at(-1);
  for (const value of [s.key, session.id, scratch, 'never-emit-fixture-payload']) {
    assert.ok(!emitted.includes(value), 'private fixture text in a monitor frame');
  }
});

test('B8: shutdown ends an open stream by itself, exits 0 and frees the port', async t => {
  const s = await start(t);
  const session = await open(t, s);
  await handshake(s, session);
  const began = Date.now();
  s.child.stdin.write('{"type":"shutdown"}\n');
  assert.equal(await within(s.exit, 4000, 'Shutdown with an open stream timed out'), 0);
  // The server abandons connections after 3 s. Finishing well inside that bound proves the stream was ended.
  assert.ok(Date.now() - began < 2000, 'an open stream delayed shutdown');
  await within(session.stream.done, 2000, 'The stream was not ended');
  await release(await reserve(s.port));
});

test('B9: MAX_SSE_SESSIONS caps open streams and a closed stream frees its slot', async t => {
  const s = await start(t, { env: { MAX_SSE_SESSIONS: '1' } });
  const first = await open(t, s);
  const full = await request(s, '/sse');
  assert.equal(full.status, 503);
  assert.deepEqual(JSON.parse(full.data), { error: 'Too many active SSE sessions' });
  await handshake(s, first); // The refused attempt did not disturb the open session.
  // As in the TS monitor, the refused attempt is an authorized request: counted once, with the bytes of its refusal.
  let seen;
  for (const until = Date.now() + 3000; Date.now() < until; await delay(40)) {
    seen = s.events().filter(e => e.type === 'monitor:snapshot').map(e => e.snapshot)
      .find(x => x.totalRequests === 4 && x.activeHttp === 0);
    if (seen) break;
  }
  assert.ok(seen, 'two stream requests and the two handshake posts are counted');
  assert.equal(seen.totalSent, first.stream.bytes + Buffer.byteLength(full.data) + 16);
  assert.equal(seen.activeSse, 1);
  await first.stream.close();
  let again;
  for (const until = Date.now() + 3000; Date.now() < until; await delay(40)) {
    again = await openStream(s);
    if (again.status === 200) break;
    await again.close();
  }
  t.after(() => again.close());
  assert.equal(again.status, 200, 'the slot must be released after the stream closes');
  // The earliest transition: a stream closed before `initialize` also retires its session and frees the slot.
  const early = (await again.wait(() => true, 4000, 'endpoint event')).data;
  await again.close();
  const ping = { jsonrpc: '2.0', id: ++seq, method: 'ping' };
  let stale;
  for (const until = Date.now() + 3000; Date.now() < until; await delay(40)) {
    stale = await send(s, early, ping);
    if (stale.status === 404) break;
  }
  assert.equal(stale.status, 404, 'a stream closed before initialize must retire its session');
  assert.deepEqual(JSON.parse(stale.data), gone);
  await handshake(s, await open(t, s)); // The slot is free again and the new session works.
});
