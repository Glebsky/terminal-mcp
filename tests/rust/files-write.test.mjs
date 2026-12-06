// SPEC-011 R3b: the five tools that change files. The TS server is the oracle. Each server works on its
// own tree: the two trees are planted the same way in different temp folders, every call is sent to both,
// and after every call the answers and the state of the two trees must be equal (tests/rust/_tree.mjs).
// In answers and audit records the root of a tree is written as <ROOT>; nothing else is made equal.
import test from 'node:test';
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { isDeepStrictEqual } from 'node:util';
import { start, reserve, release, within } from './_native.mjs';
import { MARKER, stopNative, ask, kind } from './_pair.mjs';
import { snapshotTree, diffTrees } from './_tree.mjs';
import { startServer } from '../conformance/_server.mjs';
import { connect, toolContract } from '../conformance/_client.mjs';

// What the Rust server offers after R3b, in the order the TS server registers its tools (AC2).
const TOOLS = ['file_read', 'file_write', 'file_replace', 'file_search', 'file_list', 'file_stat', 'file_mkdir',
  'file_move', 'file_delete', 'workspace_get_cwd', 'workspace_set_cwd'];
const contract = JSON.parse(await fs.readFile(new URL('../../contracts/tools.json', import.meta.url), 'utf8'));
const PRIVATE = '# private fixture phrase\n';
const BS = String.fromCharCode(92);
const AUDIT = 'audit.jsonl';

async function plant() {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), 'mcp-wr-'));
  const outside = await fs.mkdtemp(path.join(os.tmpdir(), 'mcp-wo-'));
  const at = (...parts) => path.join(root, ...parts);
  const put = async (rel, data) => { await fs.mkdir(path.dirname(at(rel)), { recursive: true }); await fs.writeFile(at(rel), data); };
  const cleanup = async () => {
    await fs.chmod(at('ro.txt'), 0o666).catch(() => {});
    for (const dir of [root, outside]) await fs.rm(dir, { recursive: true, force: true, maxRetries: 4 });
  };
  try {
    await put('a.txt', 'Привет, ёж!\n');
    await put('notes.md', 'one\ntwo\nthree\ntwo\n');
    await put('crlf.txt', 'a\r\nb\r\n');
    await put('bom.txt', '\ufeffbom');
    await put('cp1251.txt', Buffer.from([0xcf, 0xf0, 0xe8, 0xe2, 0xe5, 0xf2]));
    await put('long.txt', 'x'.repeat(150));
    await put('queue.txt', Array.from({ length: 20 }, (_, i) => `item-${i} old\n`).join(''));
    await put('sub/04.txt', 'four'); await put('sub/deep/05.txt', 'five');
    await put('dir-full/x.txt', 'x'); await put('dir-full/y/z.txt', 'z');
    await put('Mixed Case/File.TXT', 'case'); await put('данные/файл.txt', 'данные');
    await put('ordinary.txt', `token = "abc"; ${MARKER} | конец`);
    for (const rel of ['.env', '.env.local', '.env.example', '.fixture-settings/.env', 'owner-data/locked.txt',
      'vault/secret.txt']) await put(rel, PRIVATE);
    await put(AUDIT, '');
    await put('ro.txt', 'read only'); await fs.chmod(at('ro.txt'), 0o444);
    await fs.mkdir(at('empty-dir')); await fs.mkdir(at('gone'));
    await fs.writeFile(path.join(outside, 'sentinel.txt'), 'OUTSIDE_ONLY');
    // One file with two names: one inside the root, one outside it (AC13).
    await fs.writeFile(path.join(outside, 'twin.txt'), 'two names');
    await fs.link(path.join(outside, 'twin.txt'), at('twin.txt'));
    // Junctions need no privilege on Windows. One stays inside, one leaves the root, one has lost its target.
    await fs.symlink(at('sub'), at('link-in'), 'junction');
    await fs.symlink(outside, at('link-out'), 'junction');
    await fs.symlink(at('gone'), at('link-gone'), 'junction');
    await fs.rmdir(at('gone'));
  } catch (error) { await cleanup(); throw error; }
  return { root, outside, at, cleanup };
}
// The tree of one server and the folder outside it, as one snapshot. The audit file grows by design.
async function shot(f) {
  const inside = await snapshotTree(f.root, { skip: name => name === AUDIT, marks: { '<OUTSIDE>': f.outside } });
  const beyond = await snapshotTree(f.outside);
  return [...inside, ...beyond.map(entry => ({ ...entry, path: '<OUTSIDE>/' + entry.path }))];
}
// The two folders of one tree in the text of an answer, written as their marks. An answer spells a path
// plainly, with doubled backslashes inside JSON text, or with slashes when the caller did.
function marker(f) {
  const literal = text => text.replace(/[.*+?^${}()|[\]\\]/g, BS + '$&');
  const pairs = [['<OUTSIDE>', f.outside], ['<ROOT>', f.root]].flatMap(([mark, dir]) =>
    [dir.split(BS).join(BS + BS), dir, dir.split(BS).join('/')].map(spelt => [new RegExp(literal(spelt), 'gi'), mark]));
  return text => pairs.reduce((out, [spelt, mark]) => out.replace(spelt, mark), text);
}
const deep = (value, change) => typeof value === 'string' ? change(value)
  : Array.isArray(value) ? value.map(item => deep(item, change))
  : value && typeof value === 'object' ? Object.fromEntries(Object.entries(value).map(([key, item]) => [key, deep(item, change)]))
  : value;
const said = answer => (answer.thrown ?? String(answer.result.content?.[0]?.text)).replace(/\s+/g, ' ').slice(0, 200);

// fetch refuses a fixed list of ports, the largest of them 10080, and a PC may hand out free ports from 1024.
async function clearPort() {
  for (;;) {
    const held = await reserve(), { port } = held.address();
    await release(held);
    if (port > 10080) return port;
  }
}
// The TS server on one tree and the Rust server on another, with the same owner settings. `loose`: the
// calls of the test run at once, so the two servers may take them in another order and the test itself
// says what must hold; the call by call comparison is not made.
async function scene(t, extra, run, loose = false) {
  const sides = {};
  try {
    for (const side of ['ts', 'rust']) {
      const f = await plant();
      sides[side] = { f };
      const env = { BASIC_AUTH_PASSWORD: MARKER, ...extra, AUDIT_LOG_FILE: f.at(AUDIT),
        PROTECTED_PATHS: [f.at('owner-data', 'locked.txt'), f.at('vault'), f.at(AUDIT)].join(';') };
      const port = await clearPort();
      sides[side].server = side === 'ts' ? await startServer({ root: f.root, env, port })
        : await start(t, { root: f.root, port, env: { ...env, DOTENV_PATH: f.at('.fixture-settings', '.env') } });
      sides[side].client = await connect(sides[side].server);
    }
    const c = await pairing(sides);
    await run(c, sides);
    if (!loose) await c.finish();
  } finally {
    for (const s of Object.values(sides)) await s.client?.close().catch(() => {});
    await sides.ts?.server?.stop();
    await stopNative(sides.rust?.server);
    for (const s of Object.values(sides)) await s.f.cleanup();
  }
}
/**
 * `both(id, name, args, expect)` sends one call to the TS server and then to the Rust server, each on its
 * own tree, and returns the TS answer. `args` may be a function of the tree, for a path that names it.
 * `expect` is how the TS oracle must answer: two identical failures prove nothing. `via` holds other
 * clients of the two servers to send the call through, for a session with a working folder of its own.
 */
async function pairing(sides) {
  const log = [], oracle = [], answers = [], states = [], touched = { ts: [], rust: [] };
  const plain = { ts: marker(sides.ts.f), rust: marker(sides.rust.f) };
  let last = { ts: await shot(sides.ts.f), rust: await shot(sides.rust.f) };
  assert.deepEqual(diffTrees(last.ts, last.rust), [], 'the two trees are not planted the same way');
  async function both(id, name, args, expect, via) {
    const entry = { id, name, expect }, now = {};
    for (const side of ['ts', 'rust']) {
      const s = sides[side];
      const client = via?.[side] ?? s.client;
      entry[side] = deep(await ask(client, name, typeof args === 'function' ? args(s.f) : args), plain[side]);
      now[side] = await shot(s.f);
      // A call that is refused changes nothing, on either server.
      if (expect !== 'ok' && diffTrees(last[side], now[side]).length) touched[side].push(id);
    }
    log.push(entry);
    if (kind(entry.ts) !== expect) oracle.push(`${id}: ${kind(entry.ts)}, not ${expect}: ${said(entry.ts)}`);
    if (!isDeepStrictEqual(entry.rust, entry.ts)) answers.push(id);
    const apart = diffTrees(now.ts, now.rust)[0];
    if (apart) states.push(`${id}: ${apart.path}: ${apart.field} TS=${apart.left} Rust=${apart.right}`);
    last = now;
    return entry.ts;
  }
  // What a server recorded for its owner, without the time and with the root written as its mark.
  async function trail(side) {
    const lines = (await fs.readFile(sides[side].f.at(AUDIT), 'utf8')).split('\n').filter(Boolean);
    return lines.map(line => { const { timestamp, ...rest } = JSON.parse(line); return deep(rest, plain[side]); });
  }
  async function finish() {
    if (process.env.R3B_DUMP && log.length) await fs.appendFile(process.env.R3B_DUMP, log.map(e => JSON.stringify(e)).join('\n') + '\n');
    // The oracle first: what the test expects of TS holds whatever the Rust binary is.
    assert.deepEqual(oracle, [], 'the TS oracle did not answer these calls as the test expects');
    assert.deepEqual(touched.ts, [], 'a call the TS oracle refused changed its tree');
    // The named reason of a failure before R3b is implemented (AC1): the binary has no such tools.
    const absent = [...new Set(log.filter(e => e.rust.thrown?.includes('Unknown or disabled tool')).map(e => e.name))];
    assert.deepEqual(absent, [], 'the Rust binary has no handler for these tools: R3b is not implemented in it');
    assert.deepEqual(answers, [], `Rust answers differently from TS in ${answers.length} of ${log.length} calls`);
    assert.deepEqual(states, [], `the trees of TS and Rust differ after ${states.length} of ${log.length} calls`);
    assert.deepEqual(touched.rust, [], 'a call the Rust server refused changed its tree');
    assert.deepEqual(await trail('rust'), await trail('ts'), 'the audit files of the two servers differ');
  }
  return { both, finish, log, plain, trail };
}
const each = async (c, calls) => { for (const [id, name, args, expect] of calls) await c.both(id, name, args, expect); };
// What the TS oracle left on disk, for facts that do not depend on the comparison.
const text = (f, ...parts) => fs.readFile(f.at(...parts), 'utf8');
const beyond = f => fs.readdir(f.outside);

test('R3b: the catalog is the eleven implemented tools, described as the TS server describes them', { timeout: 60000 }, async t => {
  await scene(t, {}, async (c, { ts, rust }) => {
    const locked = TOOLS.map(name => contract.find(tool => tool.name === name));
    assert.equal(locked.includes(undefined), false, 'the locked contract does not hold every tool of this step');
    const described = (await toolContract(ts.client)).filter(tool => TOOLS.includes(tool.name));
    assert.deepEqual(described, [...locked].sort((l, r) => (l.name < r.name ? -1 : 1)), 'the locked contract no longer matches the TS server');
    assert.deepEqual((await ts.client.listTools()).tools.map(tool => tool.name).filter(name => TOOLS.includes(name)), TOOLS);
    const offered = (await rust.client.listTools()).tools.map(tool => tool.name);
    assert.deepEqual(offered, TOOLS, `the Rust binary offers ${offered.length} tools, not the eleven of R3b`);
    assert.deepEqual(await toolContract(rust.client), described, 'the Rust server describes a tool differently from the TS server');
  });
});

test('R3b file_mkdir: the same answers and the same trees', { timeout: 120000 }, async t => {
  await scene(t, {}, async (c, { ts }) => {
    await each(c, [
      ['nested', 'file_mkdir', { path: 'made/one/two' }, 'ok'],
      ['existing', 'file_mkdir', { path: 'made/one' }, 'ok'],
      ['the working folder', 'file_mkdir', { path: '.' }, 'ok'],
      ['absolute', 'file_mkdir', f => ({ path: f.at('made', 'abs') }), 'ok'],
      ['slash before the drive', 'file_mkdir', f => ({ path: '/' + f.at('made', 'slashed') }), 'ok'],
      ['spaces around', 'file_mkdir', { path: '  made/trimmed  ' }, 'ok'],
      ['backslashes', 'file_mkdir', { path: ['made', 'back', 'slash'].join(BS) }, 'ok'],
      ['cyrillic and a space', 'file_mkdir', { path: 'новая папка/внутри' }, 'ok'],
      ['through a link that stays inside', 'file_mkdir', { path: 'link-in/made' }, 'ok'],
      ['beside a protected file', 'file_mkdir', { path: 'owner-data/new' }, 'ok'],
      ['an extra argument', 'file_mkdir', { path: 'made/extra', extra: true }, 'ok'],
      ['a link that stays inside', 'file_mkdir', { path: 'link-in' }, 'ok'],
      ['a name Windows keeps for a device', 'file_mkdir', { path: 'made/NUL/inner' }, 'ok'],
      ['a dot and a space at the end of a name', 'file_mkdir', { path: 'made/dot./sp /end' }, 'ok'],
      ['where a file is', 'file_mkdir', { path: 'a.txt' }, 'err'],
      ['under a file', 'file_mkdir', { path: 'a.txt/x' }, 'err'],
      ['up', 'file_mkdir', { path: '../made' }, 'err'],
      ['outside', 'file_mkdir', f => ({ path: path.join(f.outside, 'made') }), 'err'],
      ['through a link that leaves', 'file_mkdir', { path: 'link-out/made' }, 'err'],
      ['through a link that leads nowhere', 'file_mkdir', { path: 'link-gone/made' }, 'err'],
      ['.env', 'file_mkdir', { path: '.env' }, 'err'],
      ['.env.new', 'file_mkdir', { path: '.env.new' }, 'err'],
      ['in the settings folder', 'file_mkdir', { path: '.fixture-settings/new' }, 'err'],
      ['in a protected folder', 'file_mkdir', { path: 'vault/new' }, 'err'],
      ['no arguments', 'file_mkdir', undefined, 'err'],
      ['no path', 'file_mkdir', {}, 'err'],
      ['an empty path', 'file_mkdir', { path: '' }, 'err'],
      ['a number', 'file_mkdir', { path: 5 }, 'err'],
    ]);
    assert.equal((await fs.stat(ts.f.at('sub', 'made'))).isDirectory(), true, 'the folder was not made where the link leads');
    assert.deepEqual(await beyond(ts.f), ['sentinel.txt', 'twin.txt'], 'something was made outside the root');
  });
});

test('R3b file_write: the same answers and the same trees', { timeout: 180000 }, async t => {
  await scene(t, {}, async (c, { ts }) => {
    await each(c, [
      ['a new file in new folders', 'file_write', { path: 'w/new/file.txt', data: 'hello' }, 'ok'],
      ['over it', 'file_write', { path: 'w/new/file.txt', data: 'HELLO world' }, 'ok'],
      ['append', 'file_write', { path: 'w/new/file.txt', data: '!\n', append: true }, 'ok'],
      ['append to nothing', 'file_write', { path: 'w/appended.txt', data: 'x', append: true }, 'ok'],
      ['base64', 'file_write', { path: 'w/bin.dat', data: 'AP+AQQ==', encoding: 'base64' }, 'ok'],
      ['base64 of the other alphabet, unpadded', 'file_write', { path: 'w/url.dat', data: 'AP-AQQ', encoding: 'base64' }, 'ok'],
      ['base64 with spaces', 'file_write', { path: 'w/spaced.dat', data: ' AP+A QQ==\n', encoding: 'base64' }, 'ok'],
      ['base64 that is not', 'file_write', { path: 'w/odd.dat', data: '@@not base64!!', encoding: 'base64' }, 'ok'],
      ['nothing', 'file_write', { path: 'w/empty.txt', data: '' }, 'ok'],
      ['a mark, CRLF and cyrillic', 'file_write', { path: 'a.txt', data: '\ufeffстрока\r\nвторая' }, 'ok'],
      ['absolute', 'file_write', f => ({ path: f.at('w', 'abs.txt'), data: 'abs' }), 'ok'],
      ['slash before the drive', 'file_write', f => ({ path: '/' + f.at('w', 'slashed.txt'), data: 's' }), 'ok'],
      ['spaces around', 'file_write', { path: '  w/trimmed.txt  ', data: 't' }, 'ok'],
      ['backslashes', 'file_write', { path: ['w', 'back', 'slash.txt'].join(BS), data: 'b' }, 'ok'],
      ['cyrillic and a space', 'file_write', { path: 'данные/новый файл.txt', data: 'новый' }, 'ok'],
      ['a dot at the end', 'file_write', { path: 'w/dot.', data: 'dot' }, 'ok'],
      ['a device name', 'file_write', { path: 'w/NUL', data: 'nul' }, 'ok'],
      ['through a link that stays inside', 'file_write', { path: 'link-in/via.txt', data: 'v' }, 'ok'],
      ['beside a protected file', 'file_write', { path: 'owner-data/free.txt', data: 'free' }, 'ok'],
      ['.env.example', 'file_write', { path: '.env.example', data: 'EXAMPLE=1\n' }, 'ok'],
      ['an extra argument', 'file_write', { path: 'w/extra.txt', data: 'e', extra: true }, 'ok'],
      ['base64 that goes on after its padding', 'file_write', { path: 'w/pad.dat', data: 'QQ==QUJD', encoding: 'base64' }, 'ok'],
      ['base64 with a letter that is not Latin', 'file_write', { path: 'w/wide.dat', data: 'QUJ\u0141', encoding: 'base64' }, 'ok'],
      ['base64 of one letter', 'file_write', { path: 'w/one.dat', data: 'Q', encoding: 'base64' }, 'ok'],
      ['append nothing to nothing', 'file_write', { path: 'w/none-appended.txt', data: '', append: true }, 'ok'],
      // One file with two names: an append reaches both, a swap leaves the other name what it was (AC13).
      ['append to a file with two names', 'file_write', { path: 'twin.txt', data: ' and more', append: true }, 'ok'],
      ['over a file with two names', 'file_write', { path: 'twin.txt', data: 'one name now' }, 'ok'],
      ['over a read-only file', 'file_write', { path: 'ro.txt', data: 'rw' }, 'err'],
      ['where a folder is', 'file_write', { path: 'sub', data: 'x' }, 'err'],
      ['append where a folder is', 'file_write', { path: 'sub', data: 'x', append: true }, 'err'],
      ['append nothing where a folder is', 'file_write', { path: 'sub', data: '', append: true }, 'ok'],
      ['append to a read-only file', 'file_write', { path: 'ro.txt', data: 'x', append: true }, 'err'],
      ['where a link to a folder is', 'file_write', { path: 'link-in', data: 'x' }, 'err'],
      ['.env with a dot at the end', 'file_write', { path: '.env.', data: 'x' }, 'err'],
      ['the unnamed stream of .env', 'file_write', { path: '.env::$DATA', data: 'x' }, 'err'],
      ['append to the unnamed stream of .env', 'file_write', { path: '.env::$DATA', data: 'x', append: true }, 'err'],
      ['a named stream of .env', 'file_write', { path: '.env:other', data: 'x' }, 'err'],
      ['under a file', 'file_write', { path: 'ordinary.txt/x', data: 'x' }, 'err'],
      ['up', 'file_write', { path: '../x.txt', data: 'x' }, 'err'],
      ['outside', 'file_write', f => ({ path: path.join(f.outside, 'x.txt'), data: 'x' }), 'err'],
      ['outside, over a file', 'file_write', f => ({ path: path.join(f.outside, 'sentinel.txt'), data: 'x' }), 'err'],
      ['through a link that leaves', 'file_write', { path: 'link-out/x.txt', data: 'x' }, 'err'],
      ['through a link that leaves, over a file', 'file_write', { path: 'link-out/sentinel.txt', data: 'x', append: true }, 'err'],
      ['through a link that leads nowhere', 'file_write', { path: 'link-gone/x.txt', data: 'x' }, 'err'],
      ['.env', 'file_write', { path: '.env', data: 'x' }, 'err'],
      ['.ENV, append', 'file_write', { path: '.ENV', data: 'x', append: true }, 'err'],
      ['.env.local', 'file_write', { path: '.env.local', data: 'x' }, 'err'],
      ['.env.other', 'file_write', { path: '.env.other', data: 'x' }, 'err'],
      ['a stream of .env', 'file_write', { path: '.env::$DATA', data: 'x' }, 'err'],
      ['in the settings folder', 'file_write', { path: '.fixture-settings/x.txt', data: 'x' }, 'err'],
      ['a protected file', 'file_write', { path: 'owner-data/locked.txt', data: 'x' }, 'err'],
      ['in a protected folder', 'file_write', { path: 'vault/x.txt', data: 'x' }, 'err'],
      ['the audit file', 'file_write', { path: AUDIT, data: 'x', append: true }, 'err'],
      ['no arguments', 'file_write', undefined, 'err'],
      ['no data', 'file_write', { path: 'w/none.txt' }, 'err'],
      ['data that is not text', 'file_write', { path: 'w/none.txt', data: 5 }, 'err'],
      ['an unknown encoding', 'file_write', { path: 'w/none.txt', data: 'x', encoding: 'hex' }, 'err'],
      ['append that is not a flag', 'file_write', { path: 'w/none.txt', data: 'x', append: 'yes' }, 'err'],
      ['an empty path', 'file_write', { path: '', data: 'x' }, 'err'],
    ]);
    assert.equal(await text(ts.f, 'w', 'new', 'file.txt'), 'HELLO world!\n');
    assert.deepEqual(await fs.readFile(ts.f.at('w', 'bin.dat')), Buffer.from([0x00, 0xff, 0x80, 0x41]));
    assert.equal(await text(ts.f, 'a.txt'), '\ufeffстрока\r\nвторая');
    assert.equal(await text(ts.f, 'sub', 'via.txt'), 'v');
    assert.equal(await text(ts.f, 'twin.txt'), 'one name now');
    assert.equal(await fs.readFile(path.join(ts.f.outside, 'twin.txt'), 'utf8'), 'two names and more');
    assert.equal(await fs.readFile(path.join(ts.f.outside, 'sentinel.txt'), 'utf8'), 'OUTSIDE_ONLY');
    assert.deepEqual(await beyond(ts.f), ['sentinel.txt', 'twin.txt'], 'something was written outside the root');
    for (const name of ['.env', '.env.local', 'owner-data/locked.txt', 'vault/secret.txt']) assert.equal(await text(ts.f, name), PRIVATE);
    const left = (await shot(ts.f)).map(entry => entry.path).filter(name => /\.tmp$/.test(name));
    assert.deepEqual(left, [], 'a temporary file was left behind');
    // The refusals are recorded for the owner, and what was written is not in the record.
    const record = await c.trail('ts');
    assert.ok(record.filter(line => line.action === 'protected_denied').length >= 9, 'the oracle recorded no refusals to compare');
    assert.deepEqual(record.find(line => line.action === 'file_write'), { action: 'file_write', path: '<ROOT>' + BS + 'w' + BS + 'new' + BS + 'file.txt', bytes: 5, appended: false });
  });
});

test('R3b file_replace: the same answers and the same trees', { timeout: 180000 }, async t => {
  await scene(t, {}, async (c, { ts }) => {
    const first = await c.both('one place', 'file_replace', { path: 'notes.md', target: 'one', replacement: 'ONE' }, 'ok');
    const again = await c.both('the same call again', 'file_replace', { path: 'notes.md', target: 'one', replacement: 'ONE' }, 'ok');
    await each(c, [
      ['two places', 'file_replace', { path: 'notes.md', target: 'two', replacement: 'TWO' }, 'err'],
      ['every place', 'file_replace', { path: 'notes.md', target: 'two', replacement: 'TWO', allow_multiple: true }, 'ok'],
      ['every place, again', 'file_replace', { path: 'notes.md', target: 'two', replacement: 'TWO', allow_multiple: true }, 'err'],
      ['no place', 'file_replace', { path: 'notes.md', target: 'absent', replacement: 'x' }, 'err'],
      ['no place, and the new text is there twice', 'file_replace', { path: 'notes.md', target: 'absent', replacement: 'TWO' }, 'err'],
      ['no place, and the new text is empty', 'file_replace', { path: 'notes.md', target: 'absent', replacement: '' }, 'err'],
      ['to nothing', 'file_replace', { path: 'notes.md', target: 'three\n', replacement: '' }, 'ok'],
      ['text that looks like a pattern', 'file_replace', { path: 'notes.md', target: 'ONE', replacement: "$& $$ $' $1" }, 'ok'],
      ['line ends', 'file_replace', { path: 'crlf.txt', target: 'a\r\nb', replacement: 'a\nb' }, 'ok'],
      ['after a mark', 'file_replace', { path: 'bom.txt', target: 'bom', replacement: 'BOM' }, 'ok'],
      ['cyrillic', 'file_replace', { path: 'данные/файл.txt', target: 'дан', replacement: 'ДАН' }, 'ok'],
      ['through a link that stays inside', 'file_replace', { path: 'link-in/04.txt', target: 'four', replacement: '4' }, 'ok'],
      ['an extra argument', 'file_replace', { path: 'sub/deep/05.txt', target: 'five', replacement: '5', extra: true }, 'ok'],
      // A swap gives the name another file: the name outside keeps what it had (AC13).
      ['a file with two names', 'file_replace', { path: 'twin.txt', target: 'two', replacement: 'one of two' }, 'ok'],
      ['not UTF-8', 'file_replace', { path: 'cp1251.txt', target: 'a', replacement: 'b' }, 'err'],
      ['no file', 'file_replace', { path: 'nope.txt', target: 'a', replacement: 'b' }, 'err'],
      ['a folder', 'file_replace', { path: 'sub', target: 'a', replacement: 'b' }, 'err'],
      ['a link to a folder', 'file_replace', { path: 'link-in', target: 'a', replacement: 'b' }, 'err'],
      ['a file under a file', 'file_replace', { path: 'ordinary.txt/x', target: 'a', replacement: 'b' }, 'err'],
      ['a read-only file', 'file_replace', { path: 'ro.txt', target: 'read', replacement: 'READ' }, 'err'],
      ['up', 'file_replace', { path: '../x.txt', target: 'a', replacement: 'b' }, 'err'],
      ['outside', 'file_replace', f => ({ path: path.join(f.outside, 'sentinel.txt'), target: 'OUTSIDE', replacement: 'x' }), 'err'],
      ['through a link that leaves', 'file_replace', { path: 'link-out/sentinel.txt', target: 'OUTSIDE', replacement: 'x' }, 'err'],
      ['.env', 'file_replace', { path: '.env', target: 'private', replacement: 'public' }, 'err'],
      ['a protected file', 'file_replace', { path: 'owner-data/locked.txt', target: 'private', replacement: 'public' }, 'err'],
      ['in a protected folder', 'file_replace', { path: 'vault/secret.txt', target: 'private', replacement: 'public' }, 'err'],
      ['the audit file', 'file_replace', { path: AUDIT, target: 'a', replacement: 'b' }, 'err'],
      ['no arguments', 'file_replace', undefined, 'err'],
      ['no target', 'file_replace', { path: 'notes.md', replacement: 'x' }, 'err'],
      ['an empty target', 'file_replace', { path: 'notes.md', target: '', replacement: 'x' }, 'err'],
      ['no replacement', 'file_replace', { path: 'notes.md', target: 'TWO' }, 'err'],
      ['a flag that is not one', 'file_replace', { path: 'notes.md', target: 'TWO', replacement: 'x', allow_multiple: 'yes' }, 'err'],
      ['an empty path', 'file_replace', { path: '', target: 'a', replacement: 'b' }, 'err'],
    ]);
    const answer = reply => JSON.parse(reply.result.content[0].text);
    assert.deepEqual(answer(first), { path: '<ROOT>' + BS + 'notes.md', replacements: 1 });
    assert.deepEqual(answer(again), { path: '<ROOT>' + BS + 'notes.md', replacements: 0, already_applied: true });
    assert.equal(await text(ts.f, 'notes.md'), "$& $$ $' $1\nTWO\nTWO\n");
    assert.equal(await text(ts.f, 'crlf.txt'), 'a\nb\r\n');
    assert.equal(await text(ts.f, 'bom.txt'), '\ufeffBOM');
    assert.deepEqual(await fs.readFile(ts.f.at('cp1251.txt')), Buffer.from([0xcf, 0xf0, 0xe8, 0xe2, 0xe5, 0xf2]));
    assert.equal(await text(ts.f, 'twin.txt'), 'one of two names');
    assert.equal(await fs.readFile(path.join(ts.f.outside, 'twin.txt'), 'utf8'), 'two names');
    assert.equal(await fs.readFile(path.join(ts.f.outside, 'sentinel.txt'), 'utf8'), 'OUTSIDE_ONLY');
  });
});

test('R3b file_move: the same answers and the same trees', { timeout: 180000 }, async t => {
  await scene(t, {}, async (c, { ts }) => {
    await each(c, [
      ['a file into new folders', 'file_move', { source: 'sub/04.txt', destination: 'moved/deep/04.txt' }, 'ok'],
      ['onto a file', 'file_move', { source: 'moved/deep/04.txt', destination: 'a.txt' }, 'err'],
      ['onto a file, replacing it', 'file_move', { source: 'moved/deep/04.txt', destination: 'notes.md', overwrite: true }, 'ok'],
      ['replacing nothing', 'file_move', { source: 'notes.md', destination: 'moved/notes.md', overwrite: true }, 'ok'],
      ['onto itself', 'file_move', { source: 'a.txt', destination: 'a.txt' }, 'err'],
      ['onto itself, spelt another way', 'file_move', { source: 'a.txt', destination: './sub/../a.txt', overwrite: true }, 'err'],
      ['only the case of a file name', 'file_move', { source: 'Mixed Case/File.TXT', destination: 'Mixed Case/file.txt' }, 'ok'],
      ['only the case of a folder name', 'file_move', { source: 'Mixed Case', destination: 'mixed case' }, 'ok'],
      ['a folder', 'file_move', { source: 'dir-full', destination: 'moved/dir-full' }, 'ok'],
      ['a folder into itself', 'file_move', { source: 'moved', destination: 'moved/inner/moved' }, 'err'],
      ['a file under itself', 'file_move', { source: 'a.txt', destination: 'a.txt/x' }, 'err'],
      ['nothing', 'file_move', { source: 'nope', destination: 'x' }, 'err'],
      ['a folder onto a folder', 'file_move', { source: 'moved/dir-full', destination: 'empty-dir' }, 'err'],
      ['a folder onto a folder, replacing it', 'file_move', { source: 'moved/dir-full', destination: 'empty-dir', overwrite: true }, 'ok'],
      ['a file onto a folder with files, replacing it', 'file_move', { source: 'crlf.txt', destination: 'empty-dir', overwrite: true }, 'ok'],
      ['a link that stays inside', 'file_move', { source: 'link-in', destination: 'moved/link-in' }, 'ok'],
      ['cyrillic and a space', 'file_move', { source: 'данные/файл.txt', destination: 'данные/новый файл.txt' }, 'ok'],
      ['absolute', 'file_move', f => ({ source: f.at('bom.txt'), destination: '/' + f.at('moved', 'bom.txt') }), 'ok'],
      ['a read-only file', 'file_move', { source: 'ro.txt', destination: 'moved/ro.txt' }, 'ok'],
      ['an extra argument', 'file_move', { source: 'long.txt', destination: 'moved/long.txt', extra: true }, 'ok'],
      // The name moves, the file stays one file with two names (AC13).
      ['a file with two names', 'file_move', { source: 'twin.txt', destination: 'moved/twin.txt' }, 'ok'],
      ['a link that leaves', 'file_move', { source: 'link-out', destination: 'moved/link-out' }, 'err'],
      ['a link that leads nowhere', 'file_move', { source: 'link-gone', destination: 'moved/link-gone' }, 'err'],
      ['out', 'file_move', { source: 'a.txt', destination: '../a.txt' }, 'err'],
      ['out through a link', 'file_move', { source: 'a.txt', destination: 'link-out/a.txt' }, 'err'],
      ['in from outside', 'file_move', f => ({ source: path.join(f.outside, 'sentinel.txt'), destination: 'sentinel.txt' }), 'err'],
      ['in through a link', 'file_move', { source: 'link-out/sentinel.txt', destination: 'sentinel.txt' }, 'err'],
      ['.env away', 'file_move', { source: '.env', destination: 'env.txt' }, 'err'],
      ['onto .env', 'file_move', { source: 'a.txt', destination: '.env', overwrite: true }, 'err'],
      ['a folder that holds a protected file', 'file_move', { source: 'owner-data', destination: 'owner-moved' }, 'err'],
      ['a protected folder', 'file_move', { source: 'vault', destination: 'vault-moved' }, 'err'],
      ['the settings folder', 'file_move', { source: '.fixture-settings', destination: 'settings-moved' }, 'err'],
      ['into a protected folder', 'file_move', { source: 'a.txt', destination: 'vault/a.txt' }, 'err'],
      ['the root', 'file_move', { source: '.', destination: 'inner' }, 'err'],
      ['no arguments', 'file_move', undefined, 'err'],
      ['no destination', 'file_move', { source: 'a.txt' }, 'err'],
      ['an empty source', 'file_move', { source: '', destination: 'x' }, 'err'],
      ['a flag that is not one', 'file_move', { source: 'a.txt', destination: 'b.txt', overwrite: 'yes' }, 'err'],
    ]);
    assert.equal(await text(ts.f, 'a.txt'), 'Привет, ёж!\n');
    assert.equal(await text(ts.f, 'moved', 'notes.md'), 'four');
    assert.equal(await text(ts.f, 'empty-dir'), 'a\r\nb\r\n');
    assert.deepEqual(await fs.readdir(ts.f.at('mixed case')), ['file.txt']);
    assert.equal(await text(ts.f, 'moved', 'link-in', 'deep', '05.txt'), 'five', 'the link no longer leads where it led');
    assert.equal(await fs.readFile(path.join(ts.f.outside, 'sentinel.txt'), 'utf8'), 'OUTSIDE_ONLY');
    assert.deepEqual(await beyond(ts.f), ['sentinel.txt', 'twin.txt'], 'something moved across the root');
    const left = (await shot(ts.f)).map(entry => entry.path).filter(name => name.includes('.mcp-backup-'));
    assert.deepEqual(left, [], 'what was replaced was left behind');
  });
});

test('R3b file_delete and the working folder: the same answers and the same trees', { timeout: 180000 }, async t => {
  await scene(t, {}, async (c, { ts }) => {
    await each(c, [
      ['a file', 'file_delete', { path: 'a.txt' }, 'ok'],
      ['the same file again', 'file_delete', { path: 'a.txt' }, 'err'],
      ['a file, with the flag of folders', 'file_delete', { path: 'notes.md', recursive: true }, 'ok'],
      ['a folder without the flag', 'file_delete', { path: 'dir-full' }, 'err'],
      ['an empty folder without the flag', 'file_delete', { path: 'empty-dir' }, 'err'],
      ['a folder', 'file_delete', { path: 'dir-full', recursive: true }, 'ok'],
      ['an empty folder', 'file_delete', { path: 'empty-dir', recursive: true }, 'ok'],
      ['nothing', 'file_delete', { path: 'nope' }, 'err'],
      ['a link that stays inside', 'file_delete', { path: 'link-in' }, 'ok'],
      ['a read-only file', 'file_delete', { path: 'ro.txt' }, 'ok'],
      ['one name of a file with two', 'file_delete', { path: 'twin.txt' }, 'ok'],
      ['cyrillic', 'file_delete', { path: 'данные', recursive: true }, 'ok'],
      ['.env.example', 'file_delete', { path: '.env.example' }, 'ok'],
      ['an extra argument', 'file_delete', { path: 'crlf.txt', extra: true }, 'ok'],
      ['a link that leaves', 'file_delete', { path: 'link-out' }, 'err'],
      ['through a link that leaves', 'file_delete', { path: 'link-out/sentinel.txt' }, 'err'],
      ['a link that leads nowhere', 'file_delete', { path: 'link-gone' }, 'err'],
      ['outside', 'file_delete', f => ({ path: path.join(f.outside, 'sentinel.txt') }), 'err'],
      ['up', 'file_delete', { path: '..', recursive: true }, 'err'],
      ['the root', 'file_delete', { path: '.', recursive: true }, 'err'],
      ['the root by its path', 'file_delete', f => ({ path: f.root, recursive: true }), 'err'],
      ['.env', 'file_delete', { path: '.env' }, 'err'],
      ['a protected file', 'file_delete', { path: 'owner-data/locked.txt' }, 'err'],
      ['a folder that holds a protected file', 'file_delete', { path: 'owner-data', recursive: true }, 'err'],
      ['a protected folder', 'file_delete', { path: 'vault', recursive: true }, 'err'],
      ['the settings folder', 'file_delete', { path: '.fixture-settings', recursive: true }, 'err'],
      ['the audit file', 'file_delete', { path: AUDIT }, 'err'],
      ['no arguments', 'file_delete', undefined, 'err'],
      ['an empty path', 'file_delete', { path: '' }, 'err'],
      ['a flag that is not one', 'file_delete', { path: 'bom.txt', recursive: 'yes' }, 'err'],
      // A path that does not start at a drive is counted from the working folder and from nowhere else (AC10).
      ['into a working folder', 'workspace_set_cwd', { path: 'sub/deep' }, 'ok'],
      ['write from it', 'file_write', { path: 'rel.txt', data: 'r' }, 'ok'],
      ['write a name the root has too', 'file_write', { path: 'ordinary.txt', data: 'local' }, 'ok'],
      ['replace a name only the root has', 'file_replace', { path: 'bom.txt', target: 'bom', replacement: 'BOM' }, 'err'],
      ['make a folder from it', 'file_mkdir', { path: 'm' }, 'ok'],
      ['move from it', 'file_move', { source: 'rel.txt', destination: 'm/rel2.txt' }, 'ok'],
      ['move a name only the root has', 'file_move', { source: 'long.txt', destination: 'long2.txt' }, 'err'],
      ['delete from it', 'file_delete', { path: '05.txt' }, 'ok'],
      ['delete a name only the root has', 'file_delete', { path: 'long.txt' }, 'err'],
      ['where it is', 'workspace_get_cwd', {}, 'ok'],
    ]);
    assert.match(await text(ts.f, 'ordinary.txt'), /конец$/, 'a write from the working folder landed in the root');
    assert.equal(await text(ts.f, 'sub', 'deep', 'ordinary.txt'), 'local');
    assert.equal(await text(ts.f, 'sub', 'deep', 'm', 'rel2.txt'), 'r');
    assert.equal(await text(ts.f, 'bom.txt'), '\ufeffbom');
    // The tree that holds the working folder goes: the working folder is the root again.
    await c.both('the tree of the working folder', 'file_delete', f => ({ path: f.at('sub'), recursive: true }), 'ok');
    const where = await c.both('where it is now', 'workspace_get_cwd', {}, 'ok');
    assert.equal(JSON.parse(where.result.content[0].text).cwd, '<ROOT>');
    await c.both('write from the root again', 'file_write', { path: 'back.txt', data: 'b' }, 'ok');
    assert.equal(await text(ts.f, 'back.txt'), 'b');
    assert.equal(await fs.readFile(path.join(ts.f.outside, 'twin.txt'), 'utf8'), 'two names');
    assert.equal(await fs.readFile(path.join(ts.f.outside, 'sentinel.txt'), 'utf8'), 'OUTSIDE_ONLY');
    for (const name of ['.env', 'owner-data/locked.txt', 'vault/secret.txt']) assert.equal(await text(ts.f, name), PRIVATE);
  });
});

test('R3b: MAX_FILE_BYTES caps a write, a file to replace in and the result of a replace', { timeout: 120000 }, async t => {
  await scene(t, { MAX_FILE_BYTES: '64' }, async (c, { ts }) => {
    await each(c, [
      ['as much as the cap', 'file_write', { path: 'cap.txt', data: 'y'.repeat(64) }, 'ok'],
      ['one byte more', 'file_write', { path: 'over.txt', data: 'y'.repeat(65) }, 'err'],
      ['one byte more, appended', 'file_write', { path: 'cap.txt', data: 'y'.repeat(65), append: true }, 'err'],
      ['bytes, not characters', 'file_write', { path: 'over.txt', data: 'é'.repeat(33) }, 'err'],
      ['bytes, not the text of base64', 'file_write', { path: 'over.txt', data: Buffer.alloc(65).toString('base64'), encoding: 'base64' }, 'err'],
      ['base64 that fits', 'file_write', { path: 'fits.dat', data: Buffer.alloc(64, 7).toString('base64'), encoding: 'base64' }, 'ok'],
      ['a result as large as the cap', 'file_replace', { path: 'notes.md', target: 'one', replacement: 'o'.repeat(49) }, 'ok'],
      ['a result one byte larger', 'file_replace', { path: 'notes.md', target: 'three', replacement: 'threes' }, 'err'],
      // An append is not counted against what the file already holds: the file grows past the cap.
      ['an append past the cap', 'file_write', { path: 'cap.txt', data: 'z', append: true }, 'ok'],
      ['a file larger than the cap', 'file_replace', { path: 'cap.txt', target: 'z', replacement: '' }, 'err'],
      ['a planted file larger than the cap', 'file_replace', { path: 'long.txt', target: 'x', replacement: 'y', allow_multiple: true }, 'err'],
    ]);
    assert.equal((await fs.stat(ts.f.at('cap.txt'))).size, 65);
    assert.equal((await fs.stat(ts.f.at('notes.md'))).size, 64);
    await assert.rejects(fs.stat(ts.f.at('over.txt')), 'a write over the cap left a file');
  });
});

test('R3b: twenty edits of one file at once all land, on both servers', { timeout: 120000 }, async t => {
  await scene(t, {}, async (c, sides) => {
    const edits = Array.from({ length: 20 }, (_, i) => ({ path: 'queue.txt', target: `item-${i} old`, replacement: `item-${i} new` }));
    const done = {};
    for (const side of ['ts', 'rust']) {
      const replies = await Promise.all(edits.map(args => ask(sides[side].client, 'file_replace', args)));
      done[side] = replies.map(reply => deep(reply, c.plain[side]));
    }
    const expected = Array.from({ length: 20 }, (_, i) => `item-${i} new\n`).join('');
    assert.deepEqual(done.ts.map(kind), edits.map(() => 'ok'), 'the TS oracle lost an edit');
    assert.equal(await text(sides.ts.f, 'queue.txt'), expected);
    const absent = done.rust.some(reply => reply.thrown?.includes('Unknown or disabled tool'));
    assert.equal(absent, false, 'the Rust binary has no handler for file_replace: R3b is not implemented in it');
    assert.deepEqual(done.rust, done.ts);
    assert.equal(await text(sides.rust.f, 'queue.txt'), expected);
    // Every edit again: each one is found already made.
    for (const args of edits) await c.both(`again ${args.target}`, 'file_replace', args, 'ok');
  });
});

const delay = ms => new Promise(resolve => setTimeout(resolve, ms));
const parsed = answer => JSON.parse(answer.result.content[0].text);

test('R3b: an SSE session changes files from its own working folder, and a tree that goes takes the working folders in it to the root', { timeout: 120000 }, async t => {
  const open = [];
  try {
    await scene(t, {}, async (c, sides) => {
      const session = async () => {
        const lane = {};
        for (const side of ['ts', 'rust']) open.push(lane[side] = await connect(sides[side].server, 'sse'));
        return lane;
      };
      const cwd = async (id, via) => parsed(await c.both(id, 'workspace_get_cwd', {}, 'ok', via)).cwd;
      const root = '<ROOT>';
      await c.both('the shared folder', 'workspace_set_cwd', { path: 'sub' }, 'ok');
      const one = await session(); // A session starts from the shared folder of that moment.
      await c.both('the folder of a session', 'workspace_set_cwd', { path: 'deep' }, 'ok', one);
      await c.both('a session writes', 'file_write', { path: 's.txt', data: 'session' }, 'ok', one);
      await c.both('a request writes', 'file_write', { path: 's.txt', data: 'shared' }, 'ok');
      await c.both('a session moves', 'file_move', { source: '05.txt', destination: 'made/five.txt' }, 'ok', one);
      await c.both('a session replaces', 'file_replace', { path: 'made/five.txt', target: 'five', replacement: '5' }, 'ok', one);
      assert.equal(await text(sides.ts.f, 'sub', 'deep', 's.txt'), 'session');
      assert.equal(await text(sides.ts.f, 'sub', 's.txt'), 'shared');
      assert.equal(await text(sides.ts.f, 'sub', 'deep', 'made', 'five.txt'), '5');
      const two = await session();
      await c.both('the folder of another session', 'workspace_set_cwd', f => ({ path: f.at('dir-full') }), 'ok', two);
      assert.equal(await cwd('another session is there', two), root + BS + 'dir-full');
      // A session removes the tree it works in: its folder and the shared one are the root again.
      await c.both('a session removes the tree', 'file_delete', f => ({ path: f.at('sub'), recursive: true }), 'ok', one);
      assert.equal(await cwd('the session after it', one), root);
      assert.equal(await cwd('a request after it', undefined), root);
      assert.equal(await cwd('another session after it', two), root + BS + 'dir-full');
      await c.both('a session writes from the root', 'file_write', { path: 'from-root.txt', data: 'r' }, 'ok', one);
      assert.equal(await text(sides.ts.f, 'from-root.txt'), 'r');
      // A request removes the tree another session works in: that session keeps its folder, as in TS.
      await c.both('a request removes the tree of a session', 'file_delete', f => ({ path: f.at('dir-full'), recursive: true }), 'ok');
      assert.equal(await cwd('that session after it', two), root + BS + 'dir-full');
      await c.both('that session writes', 'file_write', { path: 'again.txt', data: 'a' }, 'ok', two);
      assert.equal(await text(sides.ts.f, 'dir-full', 'again.txt'), 'a');
      // A configured credential in an answer is replaced whole (AC9).
      const secret = await c.both('a path that holds a configured secret', 'file_replace', { path: `x ${MARKER}.txt`, target: 'a', replacement: 'b' }, 'err');
      const told = secret.result.content[0].text;
      assert.ok(told.includes('[REDACTED]') && !told.includes('fixture-marker'), 'the oracle answered with a configured secret: ' + told);
    });
  } finally { await Promise.allSettled(open.map(client => client.close())); }
});

test('R3b: a tool that changes files and was switched off by the owner is neither listed nor callable', { timeout: 30000 }, async t => {
  const f = await plant();
  let s, client;
  try {
    s = await start(t, { root: f.root, port: await clearPort(), env: { DISABLED_TOOLS: 'file_write, FILE_DELETE;file_move_extra' } });
    client = await connect(s);
    const off = ['file_write', 'file_delete'];
    assert.deepEqual((await client.listTools()).tools.map(tool => tool.name), TOOLS.filter(name => !off.includes(name)));
    const before = await shot(f);
    for (const [name, args] of [['file_write', { path: 'a.txt', data: 'x' }], ['file_delete', { path: 'a.txt' }]]) {
      const reply = await ask(client, name, args);
      assert.ok(reply.thrown?.includes('Unknown or disabled tool'), `${name} is switched off, and answers: ${said(reply)}`);
    }
    assert.deepEqual(diffTrees(before, await shot(f)), [], 'a tool that is switched off changed the tree');
    assert.equal(kind(await ask(client, 'file_move', { source: 'a.txt', destination: 'b.txt' })), 'ok');
    assert.equal(kind(await ask(client, 'file_mkdir', { path: 'still/works' })), 'ok');
  } finally { await client?.close().catch(() => {}); await stopNative(s); await f.cleanup(); }
});

test('R3b: the monitor names a tool that changes files and carries no path, content or key', { timeout: 30000 }, async t => {
  const f = await plant();
  let s, client;
  try {
    s = await start(t, { root: f.root, port: await clearPort(), env: { BASIC_AUTH_PASSWORD: MARKER } });
    const frames = () => s.events().filter(e => e.type === 'monitor:snapshot').map(e => e.snapshot);
    s.child.stdin.write(JSON.stringify({ type: 'monitor:set', enabled: true }) + '\n');
    client = await connect(s);
    const calls = [
      ['file_mkdir', { path: 'seen-dir' }, 'ok'],
      ['file_write', { path: 'seen-dir/seen-file.txt', data: 'monitored words' }, 'ok'],
      ['file_replace', { path: 'seen-dir/seen-file.txt', target: 'monitored', replacement: 'watched' }, 'ok'],
      ['file_move', { source: 'seen-dir/seen-file.txt', destination: 'seen-dir/seen-moved.txt' }, 'ok'],
      ['file_delete', { path: 'seen-dir', recursive: true }, 'ok'],
      ['file_write', { path: '.env', data: 'x' }, 'err'],
    ];
    for (const [name, args, expect] of calls) assert.equal(kind(await ask(client, name, args)), expect, name);
    const names = [...new Set(calls.map(([name]) => name))];
    const counted = () => new Set(frames().flatMap(x => x.operations).map(o => o.operation));
    for (const until = Date.now() + 6000; !names.every(n => counted().has(n));) {
      assert.ok(Date.now() < until, `the monitor did not report ${names}: it saw ${[...counted()]}`);
      await delay(50);
    }
    assert.equal(frames().at(-1).lastActivity.operation, 'file_write');
    const wire = JSON.stringify(frames());
    for (const detail of [s.key, path.basename(f.root), 'seen-', 'monitored', 'watched', '.env', 'fixture-marker']) {
      assert.equal(wire.includes(detail), false, `a monitor snapshot carries request or file details: ${detail}`);
    }
  } finally { await client?.close().catch(() => {}); await stopNative(s); await f.cleanup(); }
});

test('R3b: a move and a write that cross at once both end, in one of the two orders', { timeout: 120000 }, async t => {
  await scene(t, {}, async (c, sides) => {
    const N = 12;
    for (const side of ['ts', 'rust']) {
      const { f, client } = sides[side], calls = [];
      for (let i = 0; i < N; i++) {
        await fs.writeFile(f.at(`cross-p${i}.txt`), 'P');
        await fs.writeFile(f.at(`cross-s${i}.txt`), 'S');
        // One name is where a write lands and where a move lands.
        calls.push(['file_write', { path: `cross-q${i}.txt`, data: 'W' }]);
        calls.push(['file_move', { source: `cross-p${i}.txt`, destination: `cross-q${i}.txt`, overwrite: true }]);
        // One name is what a move takes away and where a write lands.
        calls.push(['file_move', { source: `cross-s${i}.txt`, destination: `cross-t${i}.txt` }]);
        calls.push(['file_write', { path: `cross-s${i}.txt`, data: 'N' }]);
      }
      const sent = Promise.all(calls.map(([name, args]) => ask(client, name, args)));
      const replies = await within(sent, 60000, `${side}: the crossing calls did not end`);
      const failed = replies.map((reply, i) => kind(reply) === 'ok' ? null : `${calls[i][0]} ${JSON.stringify(calls[i][1])}: ${said(reply)}`);
      assert.deepEqual(failed.filter(Boolean), [], `${side}: a crossing call failed`);
      const read = name => fs.readFile(f.at(name), 'utf8').catch(() => null);
      for (let i = 0; i < N; i++) {
        const q = await read(`cross-q${i}.txt`), p = await read(`cross-p${i}.txt`);
        const replaced = parsed(replies[4 * i + 1]).replaced;
        // The write first: the move replaces what it wrote. The move first: the write replaces what it brought.
        assert.ok(p === null && ((q === 'P' && replaced === true) || (q === 'W' && replaced === false)),
          `${side}: pair ${i} onto one name ended as q=${q} p=${p} replaced=${replaced}`);
        const s = await read(`cross-s${i}.txt`), moved = await read(`cross-t${i}.txt`);
        assert.ok((moved === 'S' && s === 'N') || (moved === 'N' && s === null),
          `${side}: pair ${i} on one source ended as t=${moved} s=${s}`);
      }
      const left = (await fs.readdir(f.root)).filter(name => name.includes('.mcp-backup-') || name.endsWith('.tmp'));
      assert.deepEqual(left, [], `${side}: a backup or a temporary file was left behind`);
    }
  }, true);
});

// Another program keeps a file open and lets nobody rename over it, move it or remove it, for `ms`.
async function hold(file, ms) {
  const script = `$f = [IO.File]::Open('${file}', 'Open', 'Read', 'ReadWrite'); [Console]::Out.WriteLine('held'); Start-Sleep -Milliseconds ${ms}; $f.Close()`;
  const child = spawn('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', script], { stdio: ['ignore', 'pipe', 'inherit'] });
  const gone = once(child, 'exit');
  const [first] = await within(once(child.stdout, 'data'), 20000, 'the program that holds the file did not start');
  assert.match(String(first), /held/);
  // In an object: a promise returned from an async function would be waited for, and the file let go.
  return { gone };
}

test('R3b: a reader sees whole files only, and a file another program holds is written as TS writes it', { timeout: 180000 }, async t => {
  await scene(t, {}, async (c, sides) => {
    // Larger than one request used to be allowed in the Rust server (64 KB), smaller than MAX_FILE_BYTES.
    const versions = ['a', 'b'].map(letter => letter.repeat(300000));
    for (const side of ['ts', 'rust']) {
      const { f, client } = sides[side], file = f.at('whole.txt');
      await fs.writeFile(file, versions[0]);
      let stop = false, seen = 0;
      const torn = [];
      const reader = (async () => {
        while (!stop) {
          const got = await fs.readFile(file, 'utf8').catch(() => null);
          if (got === null) { await delay(1); continue; }
          seen++;
          if (!versions.includes(got)) torn.push(got.length);
          // A reader that never lets go of the file would keep every attempt to give it a new one away.
          await delay(3);
        }
      })();
      // The reader is stopped whatever happens: left running, it would keep the test from ending.
      try {
        for (let i = 1; i <= 30; i++) assert.equal(kind(await ask(client, 'file_write', { path: 'whole.txt', data: versions[i % 2] })), 'ok', side + ': write ' + i);
      } finally {
        stop = true;
        await reader;
      }
      assert.ok(seen > 0, `${side}: the reader read nothing`);
      assert.deepEqual(torn, [], `${side}: a reader saw a part of a file ${torn.length} times of ${seen}`);
    }
    // The retries of the reference take 1240 ms in all; then it writes into the file itself.
    const cases = [
      ['held through every attempt', 2600, 'file_write', { path: 'busy.txt', data: 'new words' }, 'ok', 'new words', true],
      ['let go between two attempts', 300, 'file_write', { path: 'busy.txt', data: 'new words' }, 'ok', 'new words', false],
      ['a replace in a held file', 2600, 'file_replace', { path: 'busy.txt', target: 'old', replacement: 'new' }, 'ok', 'new words', true],
      ['an append to a held file', 1200, 'file_write', { path: 'busy.txt', data: '!', append: true }, 'ok', 'old words!', false],
      ['a held file is not removed', 1500, 'file_delete', { path: 'busy.txt' }, 'err', 'old words', false],
      ['a held file is not moved', 1500, 'file_move', { source: 'busy.txt', destination: 'busy-moved.txt' }, 'err', 'old words', false],
    ];
    const outcome = { ts: [], rust: [] };
    for (const side of ['ts', 'rust']) {
      const { f, client } = sides[side];
      for (const [id, ms, name, args] of cases) {
        await fs.rm(f.at('busy-moved.txt'), { force: true });
        await fs.writeFile(f.at('busy.txt'), 'old words');
        const { gone } = await hold(f.at('busy.txt'), ms);
        const began = Date.now();
        const reply = deep(await ask(client, name, args), c.plain[side]);
        const slow = Date.now() - began >= 1200;
        const content = await fs.readFile(f.at('busy.txt'), 'utf8').catch(() => null);
        const moved = await fs.readFile(f.at('busy-moved.txt'), 'utf8').catch(() => null);
        await gone;
        outcome[side].push({ id, how: kind(reply), told: said(reply), content, moved, slow });
      }
      const left = (await fs.readdir(f.root)).filter(name => name.endsWith('.tmp'));
      assert.deepEqual(left, [], `${side}: a temporary file or a moved file was left behind`);
    }
    // Nothing is moved in any of the cases: a held file stays where it is.
    const expected = cases.map(([id, , , , how, content, slow]) => ({ id, how, content, moved: null, slow }));
    assert.deepEqual(outcome.ts.map(({ told, ...rest }) => rest), expected, 'the TS oracle did not treat a held file as the test expects');
    assert.deepEqual(outcome.rust, outcome.ts);
  }, true);
});

// Inherited from TS and repeated: the whole file is written beside the name first, and beside `a:b` that
// is a stream of the file `.a`. The rename is refused, the stream is removed, and the empty file `.a` stays.
test('R3b: a write to a named stream of a file is refused on both servers and leaves the same behind', { timeout: 120000 }, async t => {
  await scene(t, {}, async (c, sides) => {
    const seen = {};
    for (const side of ['ts', 'rust']) {
      const { f, client } = sides[side];
      const before = await fs.readFile(f.at('ordinary.txt'), 'utf8');
      const reply = deep(await ask(client, 'file_write', { path: 'ordinary.txt:other', data: 'x' }), c.plain[side]);
      const left = await fs.stat(f.at('.ordinary.txt')).then(s => s.size, () => null);
      const stream = await fs.readFile(f.at('ordinary.txt:other'), 'utf8').catch(() => null);
      seen[side] = { how: kind(reply), told: said(reply).replace(/\.\d+\.[0-9a-f]+\.tmp/, '.N.tmp'), same: (await fs.readFile(f.at('ordinary.txt'), 'utf8')) === before, left, stream };
    }
    assert.equal(seen.ts.how, 'err');
    assert.match(seen.ts.told, /EINVAL/);
    assert.deepEqual({ same: seen.ts.same, stream: seen.ts.stream }, { same: true, stream: null }, 'the file or a stream of it was changed');
    assert.deepEqual(seen.rust, seen.ts);
  }, true);
});

// A review read the order of the complaints off the contract file, where the fields are sorted. The
// reference complains in the order of its own schema, and so must the Rust server.
test('R3b: when every argument is wrong at once, both servers complain alike', { timeout: 120000 }, async t => {
  await scene(t, {}, async c => {
    await each(c, [
      ['file_read', 'file_read', { path: 1, encoding: 'x', offset: -1, length: 0 }, 'err'],
      ['file_write', 'file_write', { path: 1, data: 2, encoding: 'x', append: 'y' }, 'err'],
      ['file_replace', 'file_replace', { path: 1, target: '', replacement: 3, allow_multiple: 'y' }, 'err'],
      ['file_search', 'file_search', { path: 1, pattern: 2, query: 3, case_sensitive: 'y', max_results: 0 }, 'err'],
      ['file_list', 'file_list', { path: 1, recursive: 'y', max_entries: 0, offset: -1 }, 'err'],
      ['file_stat', 'file_stat', { path: '' }, 'err'],
      ['file_mkdir', 'file_mkdir', {}, 'err'],
      ['file_move', 'file_move', { source: 1, destination: '', overwrite: 'y' }, 'err'],
      ['file_delete', 'file_delete', { path: 1, recursive: 'y' }, 'err'],
      ['workspace_set_cwd', 'workspace_set_cwd', { path: 1 }, 'err'],
    ]);
  });
});

// One file_mkdir of a path 1000 folders deep used to end the Rust server: a call frame a level. That depth
// takes minutes here, because Windows opens a long path slowly; the stack itself is tested in Rust, on a
// small one (files/tests.rs). This is the same work on both servers at a depth that takes seconds.
test('R3b: a deep tree is searched, listed, made and removed alike, and the server lives on', { timeout: 170000 }, async t => {
  await scene(t, {}, async (c, sides) => {
    const depth = 250, seen = {};
    for (const side of ['ts', 'rust']) {
      const { f, client } = sides[side];
      const deep = '\\\\?\\' + f.at('deep') + '\\a'.repeat(depth);
      await fs.mkdir(deep, { recursive: true });
      await fs.writeFile(deep + '\\leaf.txt', 'needle');
      const how = [];
      for (const [name, args] of [
        ['file_search', { path: 'deep', pattern: 'leaf.*' }],
        ['file_list', { path: 'deep', recursive: true, max_entries: 5 }],
        ['file_mkdir', { path: 'made-deep' + '/b'.repeat(depth) }],
        ['file_delete', { path: 'made-deep', recursive: true }],
        ['file_delete', { path: 'deep', recursive: true }],
        ['file_stat', { path: '.' }],
      ]) how.push(name + ' ' + kind(await ask(client, name, args).catch(() => ({ thrown: true }))));
      const left = await fs.stat(f.at('deep')).then(() => true, () => false);
      seen[side] = { how, left };
      await fs.rm('\\\\?\\' + f.at('deep'), { recursive: true, force: true });
      await fs.rm('\\\\?\\' + f.at('made-deep'), { recursive: true, force: true });
    }
    assert.equal(seen.rust.how.at(-1), 'file_stat ok', 'the Rust server did not live through a deep tree');
    assert.deepEqual(seen.rust, seen.ts);
  }, true);
});

// The reference leaves after its grace bound whatever is still at work. The Rust server used to wait for
// a tool call to end, however long it took.
test('R3b: shutdown does not wait for a tool call that is still at work', { timeout: 120000 }, async t => {
  await scene(t, {}, async (c, sides) => {
    const { client, server, f } = sides.rust;
    // Hundreds of folders, one under another: seconds of work on any machine this runs on.
    let ended = false;
    const call = ask(client, 'file_mkdir', { path: 'slow' + '/b'.repeat(900) }).finally(() => { ended = true; });
    await delay(400);
    assert.ok(!ended, 'the call ended before the shutdown: it is too quick here to show anything');
    const began = Date.now();
    server.child.stdin.write('{"type":"shutdown"}\n');
    assert.equal(await within(server.exit, 6000, 'the server waited for the call instead of stopping'), 0);
    const took = Date.now() - began;
    assert.ok(took < 5000, `shutdown took ${took} ms`);
    await call;
    await fs.rm('\\\\?\\' + f.at('slow'), { recursive: true, force: true });
  }, true);
});
