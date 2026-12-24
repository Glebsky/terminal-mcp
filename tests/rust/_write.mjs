// SPEC-011 R3b: the five tools that change files. The TS server is the oracle. Each server works on its
// own tree: the two trees are planted the same way in different temp folders, every call is sent to both,
// and after every call the answers and the state of the two trees must be equal (tests/rust/_tree.mjs).
// In answers and audit records the root of a tree is written as <ROOT>; nothing else is made equal.
// This is the stand of the files-write*.test.mjs files: the planted trees, the two servers and the comparison.
import { realpathSync } from 'node:fs';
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
export const TOOLS = ['file_read', 'file_write', 'file_replace', 'file_search', 'file_list', 'file_stat', 'file_mkdir',
  'file_move', 'file_delete', 'workspace_get_cwd', 'workspace_set_cwd'];
export const contract = JSON.parse(await fs.readFile(new URL('../../contracts/tools.json', import.meta.url), 'utf8'));
export const PRIVATE = '# private fixture phrase\n';
export const BS = String.fromCharCode(92);
export const AUDIT = 'audit.jsonl';

export async function plant() {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), 'mcp-wr-'));
  const outside = await fs.mkdtemp(path.join(os.tmpdir(), 'mcp-wo-'));
  const at = (...parts) => path.join(root, ...parts);
  const put = async (rel, data) => { await fs.mkdir(path.dirname(at(rel)), { recursive: true }); await fs.writeFile(at(rel), data); };
  const cleanup = async () => {
    await fs.chmod(at('ro.txt'), 0o666).catch(() => {});
    for (const dir of [root, outside]) await fs.rm(dir, { recursive: true, force: true, maxRetries: 20, retryDelay: 500 });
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
export async function shot(f) {
  const inside = await snapshotTree(f.root, { skip: name => name === AUDIT, marks: { '<OUTSIDE>': f.outside } });
  const beyond = await snapshotTree(f.outside);
  return [...inside, ...beyond.map(entry => ({ ...entry, path: '<OUTSIDE>/' + entry.path }))];
}
// The two folders of one tree in the text of an answer, written as their marks. An answer spells a path
// plainly, with doubled backslashes inside JSON text, or with slashes when the caller did.
export function marker(f) {
  const literal = text => text.replace(/[.*+?^${}()|[\]\\]/g, BS + '$&');
  // A folder is also written as Windows spells it in full: a temporary folder named with an 8.3 short
  // name (C:\Users\RUNNER~1 on a runner) comes back from a shell as C:\Users\runneradmin.
  const long = dir => { try { return realpathSync.native(dir); } catch { return dir; } };
  const pairs = [['<OUTSIDE>', f.outside], ['<ROOT>', f.root]].flatMap(([mark, dir]) => [...new Set([dir, long(dir)])].flatMap(form =>
    [form.split(BS).join(BS + BS), form, form.split(BS).join('/')].map(spelt => [new RegExp(literal(spelt), 'gi'), mark])));
  return text => pairs.reduce((out, [spelt, mark]) => out.replace(spelt, mark), text);
}
export const deep = (value, change) => typeof value === 'string' ? change(value)
  : Array.isArray(value) ? value.map(item => deep(item, change))
  : value && typeof value === 'object' ? Object.fromEntries(Object.entries(value).map(([key, item]) => [key, deep(item, change)]))
  : value;
export const said = answer => (answer.thrown ?? String(answer.result.content?.[0]?.text)).replace(/\s+/g, ' ').slice(0, 200);

// fetch refuses a fixed list of ports, the largest of them 10080, and a PC may hand out free ports from 1024.
export async function clearPort() {
  for (;;) {
    const held = await reserve(), { port } = held.address();
    await release(held);
    if (port > 10080) return port;
  }
}
// The TS server on one tree and the Rust server on another, with the same owner settings. `loose`: the
// calls of the test run at once, so the two servers may take them in another order and the test itself
// says what must hold; the call by call comparison is not made.
export async function scene(t, extra, run, loose = false) {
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
export async function pairing(sides) {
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
    if (!isDeepStrictEqual(entry.rust, entry.ts)) { const [a, b] = [JSON.stringify(entry.ts), JSON.stringify(entry.rust)]; let k = 0; while (k < a.length && a[k] === b[k]) k++; answers.push(`${id}: apart at ${k}: TS ...${a.slice(Math.max(0, k - 40), k + 160)} | Rust ...${b.slice(Math.max(0, k - 40), k + 160)}`); }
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
    assert.deepEqual(answers, [], `Rust answers differently from TS in ${answers.length} of ${log.length} calls: ${JSON.stringify(answers.slice(0, 3)).slice(0, 1500)}`);
    assert.deepEqual(states, [], `the trees of TS and Rust differ after ${states.length} of ${log.length} calls: ${JSON.stringify(states.slice(0, 3)).slice(0, 1500)}`);
    assert.deepEqual(touched.rust, [], 'a call the Rust server refused changed its tree');
    assert.deepEqual(await trail('rust'), await trail('ts'), 'the audit files of the two servers differ');
  }
  return { both, finish, log, plain, trail };
}
export const each = async (c, calls) => { for (const [id, name, args, expect] of calls) await c.both(id, name, args, expect); };
// What the TS oracle left on disk, for facts that do not depend on the comparison.
export const text = (f, ...parts) => fs.readFile(f.at(...parts), 'utf8');
export const beyond = f => fs.readdir(f.outside);


export const delay = ms => new Promise(resolve => setTimeout(resolve, ms));
export const parsed = answer => JSON.parse(answer.result.content[0].text);


// Another program keeps a file open and lets nobody rename over it, move it or remove it, for `ms`.
export async function hold(file, ms) {
  const script = `$f = [IO.File]::Open('${file}', 'Open', 'Read', 'ReadWrite'); [Console]::Out.WriteLine('held'); Start-Sleep -Milliseconds ${ms}; $f.Close()`;
  const child = spawn('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', script], { stdio: ['ignore', 'pipe', 'inherit'] });
  const gone = once(child, 'exit');
  const [first] = await within(once(child.stdout, 'data'), 20000, 'the program that holds the file did not start');
  assert.match(String(first), /held/);
  // In an object: a promise returned from an async function would be waited for, and the file let go.
  return { gone };
}
