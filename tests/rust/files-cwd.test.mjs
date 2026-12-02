// SPEC-011 R3a part 2: workspace_set_cwd. The TS server is the oracle. The working folder is server state,
// so both servers get the same calls in the same order: all /mcp clients of one process share one folder,
// every legacy SSE session starts from that folder and then keeps its own.
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { start, NATIVE_TOOLS, nativeCatalog } from './_native.mjs';
import { connect, toolContract } from '../conformance/_client.mjs';
import { MARKER, ask, body, comparer, kind, refusals, servers, stopNative } from './_pair.mjs';

const PRIVATE = '# private fixture phrase\n';
const delay = ms => new Promise(resolve => setTimeout(resolve, ms));

async function plant() {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), 'mcp-conf-'));
  const outside = await fs.mkdtemp(path.join(os.tmpdir(), 'mcp-boundary-'));
  const at = (...parts) => path.join(root, ...parts);
  const put = async (rel, data) => { await fs.mkdir(path.dirname(at(rel)), { recursive: true }); await fs.writeFile(at(rel), data); };
  const cleanup = async () => { for (const dir of [root, outside]) await fs.rm(dir, { recursive: true, force: true, maxRetries: 4 }); };
  try {
    await put('a.txt', 'ROOT A\n'); await put('root.txt', 'ROOT ONLY\n'); await put('only-root/r.txt', 'r');
    await put('projA/a.txt', 'A\n'); await put('projA/deep/x.txt', 'x'); await put('projB/a.txt', 'B\n');
    await put('Mixed Case/File.TXT', 'case'); await put('not-dir.txt', 'file');
    for (const rel of ['.env', '.fixture-settings/.env', 'vault/inner/secret.txt']) await put(rel, PRIVATE);
    await put('audit-ts.jsonl', ''); await put('audit-rust.jsonl', '');
    await fs.mkdir(at('gone'));
    await fs.writeFile(path.join(outside, 'sentinel.txt'), 'OUTSIDE_ONLY');
    // Junctions need no privilege on Windows. One stays inside, one leaves the root, one has lost its target.
    await fs.symlink(at('projA'), at('link-in'), 'junction');
    await fs.symlink(outside, at('link-out'), 'junction');
    await fs.symlink(at('gone'), at('link-gone'), 'junction');
    await fs.rmdir(at('gone'));
  } catch (error) { await cleanup(); throw error; }
  return { root, outside, at, cleanup };
}
const settings = f => ({ PROTECTED_PATHS: [f.at('vault'), f.at('audit-ts.jsonl'), f.at('audit-rust.jsonl')].join(';') });
const names = async dir => (await fs.readdir(dir, { recursive: true })).sort();

test('R3a-2: workspace_set_cwd answers as TS and moves the relative paths of every file tool', { timeout: 120000 }, async t => {
  const f = await plant();
  let pair, a, b;
  try {
    pair = await servers(t, f, settings(f));
    a = await connect(pair.ts); b = await connect(pair.rs);
    const c = comparer(), go = c.lane(a, b), { at, root: R } = f;
    const before = await names(R);
    // G1: exactly the implemented tools, described as the locked contract describes them, in the TS order.
    assert.deepEqual((await a.listTools()).tools.map(x => x.name).filter(n => NATIVE_TOOLS.includes(n)), NATIVE_TOOLS);
    assert.deepEqual((await b.listTools()).tools.map(x => x.name), NATIVE_TOOLS);
    assert.deepEqual(await toolContract(b), nativeCatalog(true));
    let here = R, n = 0;
    // `to` is the folder TS must report; without it TS must refuse and the folder must stay where it was.
    const set = async (p, to) => {
      const answer = await go(`${++n} set ${p}`, 'workspace_set_cwd', { path: p }, to ? 'ok' : 'err');
      if (to) { assert.equal(body(answer).cwd, to, `set ${p}`); here = to; }
      assert.equal(body(await go(`${++n} cwd after ${p}`, 'workspace_get_cwd', {}, 'ok')).cwd, here, `the folder after set ${p}`);
    };
    const call = async (name, args, expect) => go(`${++n} ${name} ${JSON.stringify(args)}`, name, args, expect);
    try {
      const out = path.join(f.outside, 'sentinel.txt'), beside = path.join('..', path.basename(f.outside));
      await call('workspace_get_cwd', {}, 'ok');
      await set('projA', at('projA'));
      // G4: a relative path is looked up in the working folder first.
      assert.equal(body(await call('file_stat', { path: 'a.txt' }, 'ok')).path, at('projA', 'a.txt'));
      assert.equal(body(await call('file_read', { path: 'a.txt' }, 'ok')).data, 'A\n');
      assert.equal(body(await call('file_list', { path: '.' }, 'ok')).root, at('projA'));
      for (const p of ['.', ' ', 'deep/../a.txt']) await call('file_stat', { path: p }, 'ok');
      // A name that is missing there but exists under FILES_ROOT means the root, for reading only.
      assert.equal(body(await call('file_stat', { path: 'root.txt' }, 'ok')).path, at('root.txt'));
      assert.equal(body(await call('file_read', { path: 'only-root/r.txt' }, 'ok')).data, 'r');
      assert.equal(body(await call('file_list', { path: 'only-root' }, 'ok')).root, at('only-root'));
      await call('file_stat', { path: 'projB/a.txt' }, 'ok');
      await call('file_stat', { path: 'nope.txt' }, 'err');
      await call('file_read', { path: 'nope.txt' }, 'err');
      // Names that leave the root from the folder or from the root: refused whether or not they exist.
      for (const p of [path.join(beside, 'sentinel.txt'), path.join(beside, 'nope.txt'), path.relative(at('projA'), out), out]) {
        for (const name of ['file_stat', 'file_read', 'file_list']) await call(name, { path: p }, 'err');
      }
      await set('deep', at('projA', 'deep'));
      assert.equal(body(await call('file_read', { path: '../a.txt' }, 'ok')).data, 'A\n');
      await call('file_stat', { path: 'x.txt' }, 'ok');
      await set('..', at('projA'));
      await set('../projB', at('projB'));
      await set('.', at('projB'));
      await set(' ', at('projB'));
      await set('projA', at('projA')); // Not in projB, but in the root.
      await set(R, R);
      await set(at('projA', 'deep'), at('projA', 'deep'));
      await set('/' + at('projB'), at('projB'));
      await set(` ${R} `, R);
      await set('mixed case', at('mixed case')); // The folder keeps the spelling it was given.
      assert.equal(body(await call('file_stat', { path: 'File.TXT' }, 'ok')).path, at('mixed case', 'File.TXT'));
      await set(R, R);
      await set('link-in', at('link-in'));
      assert.equal(body(await call('file_read', { path: 'a.txt' }, 'ok')).data, 'A\n');
      await set('deep', at('link-in', 'deep'));
      await set(R, R);
      await set('projA/', at('projA'));
      await set('deep\\..\\deep\\..', at('projA'));
      // G2: every refusal, from a folder that is not the root. None of them moves the folder.
      for (const p of ['missing', 'not-dir.txt', 'a.txt', '..\\..', f.outside, out, '../link-out', '../link-gone', '../.env',
        '../.fixture-settings', '../vault', '../vault/inner', 'Q:\\', '\\\\?\\' + at('projB'), 'NUL']) await set(p);
      // G9: arguments that are not a path.
      for (const args of [{}, { path: '' }, { path: 5 }, { path: null }, { path: ['projB'] }, undefined]) {
        await go(`${++n} invalid ${JSON.stringify(args)}`, 'workspace_set_cwd', args, 'err');
      }
      assert.equal(body(await call('workspace_get_cwd', {}, 'ok')).cwd, at('projA'));
      assert.equal(body(await call('workspace_set_cwd', { path: 'deep', extra: true }, 'ok')).cwd, at('projA', 'deep'));
    } finally { await c.finish(); }
    const wire = JSON.stringify(c.log);
    assert.ok(!wire.includes('OUTSIDE_ONLY') && !wire.includes('private fixture phrase'), 'an answer carries content it may not');
    assert.deepEqual(await names(R), before, 'the calls changed the tree');
    // Both servers leave the same trace of refused server configuration for the owner.
    let seen = [], mine = [];
    for (const until = Date.now() + 3000; ;) {
      seen = await refusals(at('audit-ts.jsonl')); mine = await refusals(at('audit-rust.jsonl'));
      if ((seen.length && isSame(seen, mine)) || Date.now() >= until) break;
      await delay(50);
    }
    assert.deepEqual(mine, seen, 'the audit trails differ');
    assert.ok(seen.some(r => r.action === 'protected_denied' && r.tool === 'workspace_set_cwd'), 'TS recorded no refused workspace_set_cwd');
  } finally {
    await Promise.allSettled([a?.close(), b?.close()]);
    await pair?.ts.stop(); await stopNative(pair?.rs); await f.cleanup();
  }
});
const isSame = (l, r) => JSON.stringify(l) === JSON.stringify(r);

test('R3a-2: /mcp clients share one working folder and every SSE session keeps its own', { timeout: 120000 }, async t => {
  const f = await plant(), open = [];
  let pair;
  try {
    pair = await servers(t, f, settings(f));
    const c = comparer(), { at, root: R } = f;
    const lane = async (tag, how) => {
      const a = await connect(pair.ts, how); open.push(a);
      const b = await connect(pair.rs, how); open.push(b);
      return c.lane(a, b, tag);
    };
    let n = 0;
    const cwd = async (go, want) => assert.equal(body(await go(`${++n} cwd`, 'workspace_get_cwd', {}, 'ok')).cwd, want);
    const set = async (go, p, want) => assert.equal(body(await go(`${++n} set ${p}`, 'workspace_set_cwd', { path: p }, 'ok')).cwd, want);
    const read = async (go, want) => assert.equal(body(await go(`${++n} read`, 'file_read', { path: 'a.txt' }, 'ok')).data, want);
    try {
      const A = await lane('A ', 'http'), B = await lane('B ', 'http');
      await set(A, 'projA', at('projA')); await cwd(B, at('projA'));
      await set(B, '../projB', at('projB')); await cwd(A, at('projB')); await read(A, 'B\n');
      const S1 = await lane('S1 ', 'sse'); // A session starts from the shared folder of that moment.
      await cwd(S1, at('projB'));
      await set(A, R, R);
      const S2 = await lane('S2 ', 'sse');
      await cwd(S2, R); await cwd(S1, at('projB'));
      await set(S1, '../projA', at('projA'));
      await cwd(S2, R); await cwd(A, R); await cwd(B, R);
      await set(S2, 'projB', at('projB'));
      await cwd(S1, at('projA')); await read(S1, 'A\n'); await read(S2, 'B\n'); await read(A, 'ROOT A\n');
      await set(B, 'projA/deep', at('projA', 'deep'));
      await cwd(S1, at('projA')); await cwd(S2, at('projB')); await cwd(A, at('projA', 'deep'));
      const S3 = await lane('S3 ', 'sse');
      await cwd(S3, at('projA', 'deep'));
      await S1(`${++n} set missing`, 'workspace_set_cwd', { path: 'missing' }, 'err');
      await cwd(S1, at('projA')); await cwd(S3, at('projA', 'deep')); await cwd(B, at('projA', 'deep'));
    } finally { await c.finish(); }
  } finally {
    await Promise.allSettled(open.map(client => client.close()));
    await pair?.ts.stop(); await stopNative(pair?.rs); await f.cleanup();
  }
});

test('R3a-2: workspace_set_cwd can be switched off, and the monitor names it without the folder', { timeout: 30000 }, async t => {
  const f = await plant();
  let off, s, other, client;
  try {
    off = await start(t, { root: f.root, env: { DISABLED_TOOLS: 'workspace_set_cwd' } });
    other = await connect(off);
    assert.deepEqual((await other.listTools()).tools.map(x => x.name), NATIVE_TOOLS.filter(name => name !== 'workspace_set_cwd'));
    assert.equal(kind(await ask(other, 'workspace_set_cwd', { path: 'projA' })), 'throw', 'workspace_set_cwd is switched off');
    assert.equal(body(await ask(other, 'workspace_get_cwd', {})).cwd, f.root);
    s = await start(t, { root: f.root, env: { BASIC_AUTH_PASSWORD: MARKER } });
    const frames = () => s.events().filter(e => e.type === 'monitor:snapshot').map(e => e.snapshot);
    s.child.stdin.write(JSON.stringify({ type: 'monitor:set', enabled: true }) + '\n');
    client = await connect(s);
    assert.equal(body(await ask(client, 'workspace_set_cwd', { path: 'projA' })).cwd, f.at('projA'));
    const counted = () => new Set(frames().flatMap(x => x.operations).map(o => o.operation));
    for (const until = Date.now() + 6000; !counted().has('workspace_set_cwd');) {
      assert.ok(Date.now() < until, `the monitor did not report workspace_set_cwd: it saw ${[...counted()]}`);
      await delay(50);
    }
    assert.equal(frames().at(-1).lastActivity.operation, 'workspace_set_cwd');
    const wire = JSON.stringify(frames());
    for (const detail of [s.key, path.basename(f.root), 'projA', 'fixture-marker']) {
      assert.equal(wire.includes(detail), false, 'a monitor snapshot carries request details');
    }
  } finally {
    await Promise.allSettled([other?.close(), client?.close()]);
    await stopNative(off); await stopNative(s); await f.cleanup();
  }
});
