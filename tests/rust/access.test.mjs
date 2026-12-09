// SPEC-011 R4c: with the same settings TS and Rust start or refuse alike and answer the same before a tool
// is called (AC2-AC5, AC7). TS is the oracle: each case first checks that TS does what the case expects,
// then that Rust does the same. Origin, FULL_ACCESS and tunnels are in access-more.test.mjs.
// Not here, on purpose: HOST=0.0.0.0 (would open the port to the network and ask the firewall) and the
// default PORT 3000 (may be taken on the PC); both are read by the same code as the cases below.
import test from 'node:test';
import assert from 'node:assert/strict';
import { SIDES, launch, pair, hit, shape, newKey, LIST, MCP_HEADERS } from './_access.mjs';

const KEY = newKey();
const BASE = { MCP_API_KEY: KEY, AUTH_METHODS: 'bearer' };
const basic = (user, password) => `Basic ${Buffer.from(`${user}:${password}`).toString('base64')}`;

/** Starts both servers for every case and compares whether they started. */
async function startups(cases) {
  const differ = [];
  for (const [name, settings, expected] of cases) {
    const got = {};
    for (const side of SIDES) {
      const s = await launch(side, settings);
      got[side] = { ready: s.ready, refusal: s.refusal };
      await s.stop();
    }
    assert.equal(got.ts.ready, expected, `the TS oracle ${expected ? 'did not start' : 'started'} for "${name}": ${got.ts.refusal}`);
    if (got.rust.ready !== got.ts.ready) differ.push(`${name}: TS ${got.ts.ready ? 'starts' : 'refuses'}, Rust ${got.rust.ready ? 'starts' : `refuses (${got.rust.refusal})`}`);
  }
  assert.deepEqual(differ, [], `Rust starts differently from TS in ${differ.length} of ${cases.length} cases`);
}

/** Sends every request to both and compares the shape of the answers; `want` is the TS status. */
async function answers(both, requests) {
  const differ = [];
  for (const [name, request, want] of requests) {
    const [ts, rust] = [shape(await hit(both.ts, request)), shape(await hit(both.rust, request))];
    assert.equal(ts.status, want, `the TS oracle answered "${name}" with ${ts.status}: ${ts.body ?? ''}`);
    try { assert.deepEqual(rust, ts); } catch { differ.push(`${name}: TS ${JSON.stringify(ts)}, Rust ${JSON.stringify(rust)}`); }
  }
  assert.deepEqual(differ, [], `Rust answers differently from TS in ${differ.length} of ${requests.length} requests`);
}

const mcp = (extra = [], route = '/mcp') => ({ method: 'POST', route, headers: [['Host', '127.0.0.1:{port}'], ...MCP_HEADERS, ...extra], body: LIST });

test('R4c AC2: HOST, PORT, FILES_ROOT and MAX_SSE_SESSIONS start or refuse as in TS', { timeout: 240000 }, async () => {
  await startups([
    ['the settings of the fixture', BASE, true],
    ['HOST=localhost', { ...BASE, HOST: 'localhost' }, true],
    ['HOST not set', { ...BASE, HOST: undefined }, true],
    // PORT=0 or a word: TS takes port 3000, where the owner's working server may listen. Not started here.
    // Not started either: a PORT that is not a number also means 3000 in TS.
    ['FILES_ROOT not set: ./workspace is made', { ...BASE, FILES_ROOT: undefined }, true],
    ['FILES_ROOT relative', { ...BASE, FILES_ROOT: 'sub' }, true],
    ['FILES_ROOT missing folder', { ...BASE, FILES_ROOT: '{root}\\absent' }, true],
    ['MAX_SSE_SESSIONS=5', { ...BASE, MAX_SSE_SESSIONS: '5' }, true],
    // TS starts: a value that is not a positive whole number falls back to the default.
    ['MAX_SSE_SESSIONS=0', { ...BASE, MAX_SSE_SESSIONS: '0' }, true],
  ]);
});

test('R4c AC3: the ways in, their refusals and the settings they need, as in TS', { timeout: 300000 }, async t => {
  await startups([
    ['key shorter than 32', { MCP_API_KEY: 'short-key', AUTH_METHODS: 'bearer' }, false],
    ['query without key', { MCP_API_KEY: undefined, AUTH_METHODS: 'query' }, false],
    ['basic with a short password', { AUTH_METHODS: 'basic', BASIC_AUTH_USER: 'owner', BASIC_AUTH_PASSWORD: 'short' }, false],
    ['basic without a user', { AUTH_METHODS: 'basic', BASIC_AUTH_PASSWORD: 'fixture-password-1' }, false],
    ['none without consent', { AUTH_METHODS: 'none' }, false],
    ['an unknown method', { ...BASE, AUTH_METHODS: 'magic' }, false],
  ]);
  const ways = {
    bearer: [true, false, false],
    query: [false, true, false],
    basic: [false, false, true],
    'bearer,basic': [true, false, true],
    'query; bearer': [true, true, false],
  };
  for (const [methods, [byHeader, byQuery, byBasic]] of Object.entries(ways)) {
    await t.test(`AUTH_METHODS=${methods}`, async t => {
      const both = await pair(t, { MCP_API_KEY: KEY, AUTH_METHODS: methods, BASIC_AUTH_USER: 'owner', BASIC_AUTH_PASSWORD: 'fixture-password-1' });
      for (const side of SIDES) assert.equal(both[side].ready, side === 'ts' ? true : both[side].ready, `the TS oracle did not start: ${both.ts.refusal}`);
      assert.ok(both.rust.ready, `Rust does not start with AUTH_METHODS=${methods}: ${both.rust.refusal}`);
      await answers(both, [
        ['health', { route: '/health' }, 200],
        ['root page', { route: '/' }, 200],
        ['no credential', mcp(), 401],
        ['wrong bearer', mcp([['Authorization', 'Bearer wrong']]), 401],
        ['right bearer', mcp([['Authorization', `Bearer ${KEY}`]]), byHeader ? 200 : 401],
        ['right X-API-Key', mcp([['X-API-Key', KEY]]), byHeader ? 200 : 401],
        ['?key=', mcp([], `/mcp?key=${KEY}`), byQuery ? 200 : 401],
        ['?api_key=', mcp([], `/mcp?api_key=${KEY}`), byQuery ? 200 : 401],
        ['?token=', mcp([], `/mcp?token=${KEY}`), byQuery ? 200 : 401],
        ['wrong ?key=', mcp([], '/mcp?key=wrong'), 401],
        ['right basic', mcp([['Authorization', basic('owner', 'fixture-password-1')]]), byBasic ? 200 : 401],
        ['wrong basic password', mcp([['Authorization', basic('owner', 'wrong-password-1')]]), 401],
        ['sse without credential', { route: '/sse' }, 401],
      ]);
    });
  }
  await t.test('AUTH_METHODS=none with consent', async t => {
    const both = await pair(t, { MCP_API_KEY: undefined, AUTH_METHODS: 'none', ALLOW_NO_AUTH: 'I_UNDERSTAND_ANYONE_CAN_CONTROL_THIS_PC' });
    assert.ok(both.ts.ready, `the TS oracle did not start: ${both.ts.refusal}`);
    assert.ok(both.rust.ready, `Rust does not start with AUTH_METHODS=none and consent: ${both.rust.refusal}`);
    await answers(both, [['no credential', mcp(), 200]]);
  });
});

test('R4c AC4: after 30 refusals within a minute the server answers 429 as TS does', { timeout: 120000 }, async t => {
  const both = await pair(t, BASE);
  assert.ok(both.ts.ready, `the TS oracle did not start: ${both.ts.refusal}`);
  assert.ok(both.rust.ready, `Rust does not start: ${both.rust.refusal}`);
  const requests = Array.from({ length: 31 }, (_, i) => [`wrong key ${i + 1}`, mcp([['Authorization', `Bearer wrong-${i}`]]), i < 30 ? 401 : 429]);
  requests.push(['right key while blocked', mcp([['Authorization', `Bearer ${KEY}`]]), undefined]);
  // The last answer is whatever TS gives; it is compared, not presumed.
  const last = requests.at(-1);
  await answers(both, requests.slice(0, -1));
  const [ts, rust] = [shape(await hit(both.ts, last[1])), shape(await hit(both.rust, last[1]))];
  assert.deepEqual(rust, ts, 'with the right key during the block Rust answers differently from TS');
});

test('R4c AC5: Host is judged as TS judges it, with patterns and with an empty list', { timeout: 240000 }, async t => {
  const hosts = [
    ['own address', [['Host', '127.0.0.1:{port}']]],
    ['localhost', [['Host', 'localhost:{port}']]],
    ['upper case', [['Host', 'LOCALHOST:{port}']]],
    ['foreign', [['Host', 'evil.test']]],
    ['subdomain of the pattern', [['Host', 'a.example.test']]],
    ['the domain of the pattern itself', [['Host', 'example.test']]],
    ['two Host headers', [['Host', '127.0.0.1:{port}'], ['Host', 'evil.test']]],
  ];
  for (const [label, list] of [['default', undefined], ['pattern', '*.example.test;127.0.0.1:{port}'], ['empty', ''], ['exact other case', 'LocalHost:{port}']]) {
    await t.test(`ALLOWED_HOSTS ${label}`, async t => {
      const both = await pair(t, { ...BASE, ALLOWED_HOSTS: list });
      assert.ok(both.ts.ready, `the TS oracle did not start: ${both.ts.refusal}`);
      assert.ok(both.rust.ready, `Rust does not start with ALLOWED_HOSTS ${label}: ${both.rust.refusal}`);
      const differ = [];
      for (const [name, headers] of hosts) {
        const [ts, rust] = [shape(await hit(both.ts, { headers })), shape(await hit(both.rust, { headers }))];
        try { assert.deepEqual(rust, ts); } catch { differ.push(`${name}: TS ${JSON.stringify(ts)}, Rust ${JSON.stringify(rust)}`); }
      }
      assert.deepEqual(differ, [], `Rust judges Host differently from TS in ${differ.length} of ${hosts.length} requests`);
    });
  }
});

test('R4c AC7: settings come from DOTENV_PATH, a variable already set wins, nothing of the file is printed', { timeout: 120000 }, async t => {
  const fileKey = newKey(), envKey = newKey();
  const files = { 'settings.env': `# fixture settings\nPORT={port}\nMCP_API_KEY=${fileKey}\nAUTH_METHODS="bearer"\nexport ALLOWED_HOSTS='127.0.0.1:{port}'\n` };
  await t.test('all from the file', async t => {
    const both = {};
    for (const side of ['ts', 'rust']) both[side] = await launch(side, { PORT: undefined, DOTENV_PATH: '{root}\\settings.env' }, { files });
    t.after(() => Promise.all(SIDES.map(side => both[side].stop())));
    assert.ok(both.ts.ready, `the TS oracle did not start from the file: ${both.ts.refusal}`);
    assert.ok(both.rust.ready, `Rust does not start from the file: ${both.rust.refusal}`);
    await answers(both, [['key from the file', mcp([['Authorization', `Bearer ${fileKey}`]]), 200]]);
    for (const side of SIDES) assert.ok(!(both[side].output() + both[side].errors()).includes(fileKey), `${side} printed the key from the file`);
  });
  await t.test('the environment wins over the file', async t => {
    const both = {};
    for (const side of ['ts', 'rust']) both[side] = await launch(side, { PORT: undefined, MCP_API_KEY: envKey, DOTENV_PATH: '{root}\\settings.env' }, { files });
    t.after(() => Promise.all(SIDES.map(side => both[side].stop())));
    assert.ok(both.ts.ready && both.rust.ready, `start: TS ${both.ts.refusal}, Rust ${both.rust.refusal}`);
    await answers(both, [
      ['key from the environment', mcp([['Authorization', `Bearer ${envKey}`]]), 200],
      ['key from the file', mcp([['Authorization', `Bearer ${fileKey}`]]), 401],
    ]);
  });
});
