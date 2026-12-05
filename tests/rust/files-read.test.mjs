// SPEC-011 R3a: the read-only file tools. The TS server is the oracle: this test starts it and the Rust
// server on one prepared tree and requires the same text for the same calls. Both are children of this
// test on loopback with random keys; the tree lives in the system temp folder and holds only fixtures.
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { isDeepStrictEqual } from 'node:util';
import { start, within, NATIVE_TOOLS, nativeCatalog } from './_native.mjs';
import { startServer } from '../conformance/_server.mjs';
import { connect, toolContract } from '../conformance/_client.mjs';

const MARKER = 'fixture-marker-"q"-0123456789'; // Stands in for a configured credential; never a real one.
const PRIVATE = '# private fixture phrase\n';
const delay = ms => new Promise(resolve => setTimeout(resolve, ms));

async function plant() {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), 'mcp-conf-'));
  const outside = await fs.mkdtemp(path.join(os.tmpdir(), 'mcp-boundary-'));
  const at = (...parts) => path.join(root, ...parts);
  const put = async (rel, data) => { await fs.mkdir(path.dirname(at(rel)), { recursive: true }); await fs.writeFile(at(rel), data); };
  const cleanup = async () => {
    await fs.chmod(at('ro.txt'), 0o666).catch(() => {});
    for (const dir of [root, outside]) await fs.rm(dir, { recursive: true, force: true, maxRetries: 4 });
  };
  try {
    await put('a.txt', 'Привет, ёж!\n');
    await put('utf8.txt', 'A€😀БZ');
    await put('b.bin', Buffer.from([0x00, 0xff, 0x80, 0x41]));
    await put('bad-utf8.bin', Buffer.from([0x41, 0xe2, 0x82, 0x42, 0xf0, 0x9f, 0x98, 0x43, 0xff, 0x80, 0xc0, 0x80, 0xed, 0xa0, 0x80, 0x44]));
    await put('empty.txt', '');
    await put('long.txt', 'x'.repeat(150) + 'é'.repeat(60));
    for (const name of ['01.txt', '02.txt', '03.txt']) await put(name, name);
    await put('sub/04.txt', 'four'); await put('sub/deep/05.txt', 'five');
    await put('node_modules/pkg/hidden.txt', 'h'); await put('.git/config', 'g'); await put('dist/out.js', 'd');
    await put('Mixed Case/File.TXT', 'case'); await put('данные/файл.txt', 'данные');
    await put('ordinary.txt', `token = "abc"; ${MARKER} | конец`);
    for (const rel of ['.env', '.env.local', '.env.example', '.fixture-settings/.env', 'owner-data/locked.txt',
      'vault/password=hunter2 x/secret.txt']) await put(rel, PRIVATE);
    await put('audit-ts.jsonl', ''); await put('audit-rust.jsonl', '');
    await put('ro.txt', 'read only'); await fs.chmod(at('ro.txt'), 0o444);
    await fs.mkdir(at('empty-dir')); await fs.mkdir(at('gone'));
    await fs.writeFile(path.join(outside, 'sentinel.txt'), 'OUTSIDE_ONLY');
    // Junctions need no privilege on Windows. One stays inside, one leaves the root, one has lost its target.
    await fs.symlink(at('sub'), at('link-in'), 'junction');
    await fs.symlink(outside, at('link-out'), 'junction');
    await fs.symlink(at('gone'), at('link-gone'), 'junction');
    await fs.rmdir(at('gone'));
  } catch (error) { await cleanup(); throw error; }
  return { root, outside, at, cleanup };
}
async function stopNative(s) {
  if (!s) return;
  s.child.stdin.end();
  await within(s.exit, 5000, 'The Rust child did not stop').catch(() => s.child.kill());
}
// What is on disk under a folder: every entry with its kind, size and modification time. Links are not followed.
async function census(dir, skip = () => false, out = [], rel = '') {
  const entries = await fs.readdir(path.join(dir, rel), { withFileTypes: true });
  for (const entry of entries.sort((l, r) => (l.name < r.name ? -1 : 1))) {
    const name = path.join(rel, entry.name);
    if (skip(name)) continue;
    const stat = await fs.lstat(path.join(dir, name));
    out.push([name, entry.isDirectory() ? 'dir' : entry.isSymbolicLink() ? 'link' : 'file', entry.isFile() ? stat.size : 0, stat.mtimeMs]);
    if (entry.isDirectory()) await census(dir, skip, out, name);
  }
  return out;
}
// Both servers on one tree with the same owner settings. They stop before the tree is removed.
async function scene(t, extra, run) {
  const f = await plant();
  let ts, rs, a, b;
  try {
    const shared = { BASIC_AUTH_PASSWORD: MARKER, ...extra,
      PROTECTED_PATHS: [f.at('owner-data', 'locked.txt'), f.at('vault'), f.at('audit-ts.jsonl'), f.at('audit-rust.jsonl')].join(';') };
    ts = await startServer({ root: f.root, env: { ...shared, AUDIT_LOG_FILE: f.at('audit-ts.jsonl') } });
    rs = await start(t, { root: f.root,
      env: { ...shared, AUDIT_LOG_FILE: f.at('audit-rust.jsonl'), DOTENV_PATH: f.at('.fixture-settings', '.env') } });
    a = await connect(ts); b = await connect(rs);
    await run({ f, ts, rs, a, b });
  } finally {
    await Promise.allSettled([a?.close(), b?.close()]);
    await ts?.stop();
    await stopNative(rs);
    await f.cleanup();
  }
}
// Everything an SDK client sees of one call: the whole result, or the protocol error.
async function ask(client, name, args) {
  try { return { result: await client.callTool({ name, arguments: args }) }; }
  catch (error) { return { thrown: String(error?.message ?? error) }; }
}
const kind = answer => answer.thrown !== undefined ? 'throw' : answer.result.isError ? 'err' : 'ok';
const body = answer => JSON.parse(answer.result.content[0].text);
function strings(value, out = []) {
  if (typeof value === 'string') out.push(value);
  else if (value && typeof value === 'object') for (const [key, item] of Object.entries(value)) { out.push(key); strings(item, out); }
  return out;
}
// Every string a client can read in an answer, with JSON text opened up.
function leaves(answer) {
  const texts = answer.thrown !== undefined ? [answer.thrown] : (answer.result.content ?? []).map(c => String(c.text));
  return texts.flatMap(text => { try { return strings(JSON.parse(text)); } catch { return [text]; } });
}
function comparer(a, b) {
  const log = [], diffs = [], oracle = [];
  async function both(id, name, args, expect) {
    const want = await ask(a, name, args), got = await ask(b, name, args);
    log.push({ id, name, args, expect, ts: want, rust: got });
    if (kind(want) !== expect) oracle.push(id);
    if (!isDeepStrictEqual(got, want)) diffs.push(id);
    return want;
  }
  async function finish() {
    if (process.env.R3A_DUMP && log.length) await fs.appendFile(process.env.R3A_DUMP, log.map(e => JSON.stringify(e)).join('\n') + '\n');
    // The oracle must answer each call the expected way: two identical failures would prove nothing.
    assert.deepEqual(oracle, [], 'the TS oracle did not answer these calls as the test expects');
    assert.deepEqual(diffs, [], `Rust differs from TS in ${diffs.length} of ${log.length} calls`);
  }
  return { both, finish, log };
}

test('R3a: TS and Rust answer the same read-only calls with the same text', { timeout: 240000 }, async t => {
  await scene(t, {}, async ({ f, ts, rs, a, b }) => {
    const c = comparer(a, b), { at, root: R } = f;
    const grows = name => name.startsWith('audit-'); // The two audit files are appended to by design.
    const before = await census(R, grows);
    assert.ok(before.length > 30, 'the census of the fixture tree is smaller than the test assumes');
    // F1: exactly the implemented tools, described as the TS server describes them, in its order.
    const described = (await toolContract(a)).filter(tool => NATIVE_TOOLS.includes(tool.name));
    assert.deepEqual(described, nativeCatalog(true), 'the locked contract no longer matches the TS server');
    assert.deepEqual((await a.listTools()).tools.map(x => x.name).filter(n => NATIVE_TOOLS.includes(n)), NATIVE_TOOLS);
    const offered = (await b.listTools()).tools.map(x => x.name), offeredAs = await toolContract(b);
    try {
      const out = path.join(f.outside, 'sentinel.txt'), up = path.relative(R, out), drive = R.slice(0, 2);
      await c.both('cwd', 'workspace_get_cwd', {}, 'ok');
      for (const [p, expect] of [
        ['a.txt', 'ok'], ['a.txt ', 'ok'], ['a.txt/', 'ok'], ['a.txt\\.', 'ok'], ['sub', 'ok'], ['sub/', 'ok'], ['.', 'ok'], [' ', 'ok'], [R, 'ok'],
        [at('Mixed Case', 'File.TXT'), 'ok'], ['mixed case/file.txt', 'ok'], ['sub/../a.txt', 'ok'], ['./sub//04.txt', 'ok'],
        ['sub\\deep\\..\\04.txt', 'ok'], ['/' + at('a.txt'), 'ok'], [drive + 'a.txt', 'ok'], ['данные/файл.txt', 'ok'], ['ro.txt', 'ok'],
        ['empty-dir', 'ok'], ['link-in', 'ok'], ['link-in/04.txt', 'ok'], ['.env', 'ok'], ['.ENV', 'ok'], ['.env.local', 'ok'],
        ['.env.example', 'ok'], ['.env::$DATA', 'ok'], ['.fixture-settings', 'ok'], ['.fixture-settings/.env', 'ok'], ['owner-data', 'ok'],
        ['owner-data/locked.txt', 'ok'], ['vault', 'ok'], ['vault/password=hunter2 x/secret.txt', 'ok'], ['audit-ts.jsonl', 'ok'],
        ['ordinary.txt', 'ok'], ['missing.txt', 'err'], ['a.txt/x', 'err'], ['.env.', 'err'], ['NUL', 'err'], ['sub/CON', 'err'],
        ['a*b?.txt', 'err'], ['link-out', 'err'], ['link-out/sentinel.txt', 'err'], ['link-gone', 'err'], [out, 'err'], [up, 'err'],
        ['..', 'err'], ['Q:a.txt', 'err'], ['\\\\?\\' + at('a.txt'), 'err'], ['\\\\.\\NUL', 'err'], ['\\Windows', 'err'],
      ]) await c.both(`stat ${p}`, 'file_stat', { path: p }, expect);

      for (const [args, expect] of [
        [{ path: '.' }, 'ok'], [{ path: '.', recursive: true }, 'ok'], [{ path: 'sub', recursive: true, max_entries: 1, offset: 1 }, 'ok'],
        [{ path: '.', max_entries: 3, offset: 2 }, 'ok'], [{ path: '.', offset: 9999 }, 'ok'], [{ path: 'empty-dir' }, 'ok'],
        [{ path: 'sub', max_entries: 2 }, 'ok'], [{ path: 'sub', max_entries: 1 }, 'ok'], [{ path: 'sub', recursive: true, max_entries: 3 }, 'ok'],
        [{ path: 'sub', recursive: true, max_entries: 2 }, 'ok'], [{ path: 'link-in' }, 'ok'], [{ path: '.fixture-settings' }, 'ok'],
        [{ path: 'vault', recursive: true }, 'ok'], [{ path: 'node_modules', recursive: true }, 'ok'], [{ path: 'Mixed Case' }, 'ok'],
        [{ path: 'данные' }, 'ok'], [{ path: R, recursive: true, max_entries: 10000 }, 'ok'], [{ path: 'a.txt' }, 'err'],
        [{ path: 'missing' }, 'err'], [{ path: 'link-out' }, 'err'], [{ path: 'link-gone' }, 'err'], [{ path: f.outside }, 'err'], [{ path: '..' }, 'err'],
      ]) await c.both(`list ${JSON.stringify(args)}`, 'file_list', args, expect);
      // Paging: follow next_offset of the oracle. Every page must match and the pages must add up to the whole listing.
      const whole = body(await c.both('list everything', 'file_list', { path: '.', recursive: true }, 'ok'));
      assert.ok(whole.entries.length > 25 && !whole.truncated, 'the fixture tree is smaller than the test assumes');
      for (const size of [1, 4, 7]) {
        const seen = [];
        for (let offset = 0, guard = 0; offset !== undefined; guard++) {
          assert.ok(guard < 500, 'paging does not end');
          const page = body(await c.both(`list page ${size}@${offset}`, 'file_list', { path: '.', recursive: true, max_entries: size, offset }, 'ok'));
          seen.push(...page.entries); offset = page.next_offset;
        }
        assert.deepEqual(seen, whole.entries, `pages of ${size} do not add up to the whole listing`);
      }

      for (const [args, expect] of [
        [{ path: 'a.txt' }, 'ok'], [{ path: 'a.txt', encoding: 'base64' }, 'ok'], [{ path: 'empty.txt' }, 'ok'],
        [{ path: 'empty.txt', encoding: 'base64' }, 'ok'], [{ path: 'b.bin' }, 'ok'], [{ path: 'b.bin', encoding: 'base64', offset: 1, length: 2 }, 'ok'],
        [{ path: 'b.bin', encoding: 'base64', offset: 4, length: 1 }, 'ok'], [{ path: 'bad-utf8.bin' }, 'ok'], [{ path: 'bad-utf8.bin', offset: 2, length: 3 }, 'ok'],
        [{ path: 'a.txt', offset: 1000 }, 'ok'], [{ path: 'a.txt', offset: Number.MAX_SAFE_INTEGER }, 'ok'], [{ path: 'link-in/04.txt' }, 'ok'],
        [{ path: 'ro.txt' }, 'ok'], [{ path: 'Mixed Case/File.TXT' }, 'ok'], [{ path: 'данные/файл.txt' }, 'ok'], [{ path: '.env.example' }, 'ok'],
        [{ path: 'ordinary.txt' }, 'ok'], [{ path: 'ordinary.txt', length: 20 }, 'ok'], [{ path: 'ordinary.txt', encoding: 'base64' }, 'ok'],
        [{ path: 'a.txt', extra: true }, 'ok'], [{ path: 'sub' }, 'err'], [{ path: 'missing.txt' }, 'err'], [{ path: '.env' }, 'err'],
        [{ path: '.ENV' }, 'err'], [{ path: '.env::$DATA' }, 'err'], [{ path: '.env.local' }, 'err'], [{ path: '.fixture-settings/.env' }, 'err'],
        [{ path: 'owner-data/locked.txt' }, 'err'], [{ path: 'vault/password=hunter2 x/secret.txt' }, 'err'], [{ path: 'audit-ts.jsonl' }, 'err'],
        [{ path: 'audit-rust.jsonl' }, 'err'], [{ path: 'link-out/sentinel.txt' }, 'err'], [{ path: out }, 'err'], [{ path: up }, 'err'],
        [{ path: 'link-gone' }, 'err'], [{ path: 'NUL' }, 'err'],
      ]) await c.both(`read ${JSON.stringify(args)}`, 'file_read', args, expect);
      // Every offset and several lengths over 1-, 2-, 3- and 4-byte characters, in both encodings.
      const text = await fs.readFile(at('utf8.txt'));
      for (let offset = 0; offset <= text.length + 1; offset++) for (const length of [1, 2, 3, 4, 5]) for (const encoding of ['utf8', 'base64']) {
        await c.both(`read utf8.txt ${encoding} ${offset}+${length}`, 'file_read', { path: 'utf8.txt', encoding, offset, length }, 'ok');
      }
      for (const length of [1, 3]) {
        const parts = [];
        for (let offset = 0, guard = 0; offset !== undefined; guard++) {
          assert.ok(guard < 100, 'reading by next_offset does not end');
          const page = body(await c.both(`read chain ${length}@${offset}`, 'file_read', { path: 'utf8.txt', offset, length }, 'ok'));
          assert.equal(page.data.includes('\ufffd'), false, 'a chunk split a character');
          parts.push(page.data); offset = page.next_offset;
        }
        assert.equal(parts.join(''), text.toString('utf8'), 'chunks do not add up to the file');
      }

      for (const [name, args] of [
        ['file_stat', {}], ['file_stat', { path: '' }], ['file_stat', { path: 5 }], ['file_stat', { path: null }], ['file_stat', { path: ['a.txt'] }],
        ['file_list', {}], ['file_list', { path: '.', max_entries: 0 }], ['file_list', { path: '.', max_entries: 10001 }],
        ['file_list', { path: '.', max_entries: 2.5 }], ['file_list', { path: '.', offset: -1 }], ['file_list', { path: '.', recursive: 'yes' }],
        ['file_list', { path: '', recursive: 1, max_entries: '5', offset: 1.5 }], ['file_read', {}], ['file_read', { path: 'a.txt', offset: -1 }],
        ['file_read', { path: 'a.txt', offset: 1.5 }], ['file_read', { path: 'a.txt', offset: '1' }], ['file_read', { path: 'a.txt', length: 0 }],
        ['file_read', { path: 'a.txt', length: 10485761 }], ['file_read', { path: 'a.txt', length: null }], ['file_read', { path: 'a.txt', encoding: 'hex' }],
        ['file_read', { path: 'a.txt', offset: Number.MAX_SAFE_INTEGER + 1 }], ['file_read', { path: '', encoding: 1, offset: -2, length: 0.5 }],
        // No arguments at all is one mistake, not one per field.
        ['file_stat', undefined], ['file_list', undefined], ['file_read', undefined], ['workspace_get_cwd', undefined],
      ]) await c.both(`invalid ${name} ${JSON.stringify(args)}`, name, args, 'err');
    } finally { await c.finish(); }
    assert.deepEqual(offered, NATIVE_TOOLS, 'the Rust server does not offer exactly the implemented tools in the TS order');
    assert.deepEqual(offeredAs, described, 'the Rust server describes a tool differently from the TS server');

    // Read-only means read-only: nothing in the tree changed while both servers answered.
    assert.deepEqual(await census(R, grows), before, 'a read-only call changed the tree');
    // A link is listed, never followed; the two skipped folders are listed without their contents.
    for (const side of ['ts', 'rust']) {
      const listed = body(c.log.find(e => e.id === 'list everything')[side]).entries;
      assert.equal(listed.find(e => e.path === at('link-out'))?.type, 'symlink', `${side}: a junction is not listed as a link`);
      for (const closed of ['link-out', 'link-in', 'link-gone', 'node_modules', '.git']) {
        assert.ok(listed.some(e => e.path === at(closed)), `${side}: ${closed} is missing from the listing`);
        assert.ok(!listed.some(e => e.path.startsWith(at(closed) + path.sep)), `${side}: the listing went inside ${closed}`);
      }
    }

    // Independent of the comparison: nothing private or outside the root reached any answer of either server.
    assert.equal(body(c.log.find(e => e.id === 'read {"path":"ordinary.txt"}').ts).data, 'token = "abc"; [REDACTED] | конец');
    for (const e of c.log) for (const answer of [e.ts, e.rust]) {
      const seen = leaves(answer);
      assert.ok(!seen.some(s => s.includes('OUTSIDE_ONLY')), `${e.id}: content from outside FILES_ROOT`);
      assert.ok(!seen.some(s => s.includes(MARKER)), `${e.id}: the configured secret was not masked`);
      if (!e.id.includes('.env.example')) assert.ok(!seen.some(s => s.includes('private fixture phrase')), `${e.id}: protected content`);
    }
    assert.equal(await fs.readFile(path.join(f.outside, 'sentinel.txt'), 'utf8'), 'OUTSIDE_ONLY');

    // SPEC-010: every refused read of server configuration is recorded the same way, in the file and for the desktop.
    const stamp = /\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z/;
    const plain = lines => lines.filter(l => l.includes('protected_denied')).map(l => { assert.match(l, stamp); return l.replace(stamp, 'T'); });
    const trail = async name => plain((await fs.readFile(at(name), 'utf8')).split('\n'));
    const refused = await trail('audit-ts.jsonl');
    assert.ok(refused.length >= 9, 'the oracle wrote no audit trail to compare');
    assert.deepEqual(await trail('audit-rust.jsonl'), refused, 'the audit file of refused reads differs');
    const spoken = lines => plain(lines.filter(l => l.startsWith('[AUDIT] ')));
    assert.deepEqual(spoken(rs.output().split(/\r?\n/)), spoken(ts.stdout.lines), 'the [AUDIT] lines for the desktop differ');
  });
});

test('R3a: MAX_FILE_BYTES caps one read and the advertised maximum on both servers', { timeout: 60000 }, async t => {
  await scene(t, { MAX_FILE_BYTES: '64' }, async ({ f, a, b }) => {
    const c = comparer(a, b);
    const read = (await toolContract(a)).find(tool => tool.name === 'file_read');
    assert.equal(read.inputSchema.properties.length.maximum, 64);
    const mine = (await toolContract(b)).find(tool => tool.name === 'file_read');
    try {
      const whole = await fs.readFile(f.at('long.txt'));
      for (const encoding of ['utf8', 'base64']) {
        const parts = [];
        for (let offset = 0, guard = 0; offset !== undefined; guard++) {
          assert.ok(guard < 50, 'paging does not end');
          const page = body(await c.both(`cap ${encoding}@${offset}`, 'file_read', { path: 'long.txt', encoding, offset }, 'ok'));
          assert.ok(page.bytes_read <= 64, 'one read returned more than MAX_FILE_BYTES');
          parts.push(Buffer.from(page.data, encoding)); offset = page.next_offset;
        }
        assert.deepEqual(Buffer.concat(parts), whole);
      }
      await c.both('cap length 64', 'file_read', { path: 'long.txt', length: 64 }, 'ok');
      await c.both('cap length 65', 'file_read', { path: 'long.txt', length: 65 }, 'err');
    } finally { await c.finish(); }
    assert.deepEqual(mine, read, 'the Rust server advertises another limit for one read');
  });
});

test('R3a: a tool switched off by the owner is neither listed nor callable', async t => {
  const f = await plant();
  let s, client;
  try {
    s = await start(t, { root: f.root, env: { DISABLED_TOOLS: 'file_read, FILE_LIST;file_stat_extra' } });
    client = await connect(s);
    assert.deepEqual((await toolContract(client)).map(tool => tool.name), NATIVE_TOOLS.filter(name => !['file_read', 'file_list'].includes(name)).sort());
    for (const name of ['file_read', 'file_list']) assert.equal(kind(await ask(client, name, { path: 'a.txt' })), 'throw', `${name} is switched off`);
    assert.equal(body(await ask(client, 'file_stat', { path: 'a.txt' })).type, 'file');
  } finally { await client?.close().catch(() => {}); await stopNative(s); await f.cleanup(); }
});

test('R3a: the monitor names the tool and carries no path, content or key', { timeout: 30000 }, async t => {
  const f = await plant();
  let s, client;
  try {
    s = await start(t, { root: f.root, env: { BASIC_AUTH_PASSWORD: MARKER } });
    const frames = () => s.events().filter(e => e.type === 'monitor:snapshot').map(e => e.snapshot);
    s.child.stdin.write(JSON.stringify({ type: 'monitor:set', enabled: true }) + '\n');
    client = await connect(s);
    assert.equal(body(await ask(client, 'file_stat', { path: 'a.txt' })).type, 'file');
    assert.equal(body(await ask(client, 'file_list', { path: 'sub' })).entries.length, 2);
    assert.equal(body(await ask(client, 'file_read', { path: 'a.txt' })).data, 'Привет, ёж!\n');
    assert.equal(kind(await ask(client, 'file_read', { path: '.env' })), 'err');
    const names = ['file_stat', 'file_list', 'file_read'];
    const counted = () => new Set(frames().flatMap(x => x.operations).map(o => o.operation));
    for (const until = Date.now() + 6000; !names.every(n => counted().has(n));) {
      assert.ok(Date.now() < until, `the monitor did not report ${names}: it saw ${[...counted()]}`);
      await delay(50);
    }
    assert.equal(frames().at(-1).lastActivity.operation, 'file_read');
    const wire = JSON.stringify(frames());
    for (const detail of [s.key, path.basename(f.root), 'a.txt', '.env', 'Привет', 'fixture-marker']) {
      assert.equal(wire.includes(detail), false, 'a monitor snapshot carries request or file details');
    }
  } finally { await client?.close().catch(() => {}); await stopNative(s); await f.cleanup(); }
});
