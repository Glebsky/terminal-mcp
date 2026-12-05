// SPEC-011 R3b (AC14): nothing outside FILES_ROOT is made, changed or removed, also while a folder on the way
// is being swapped. This test has no oracle: the TS reference works by name and has the gap that is closed
// here, so only the Rust server is asked. A worker keeps turning a junction inside the root from a folder
// inside it to a folder outside of it and back, while each of the five tools that change files is asked to
// change what is under that name. Whatever a call answers, the tree outside must be what it was before.
import test from 'node:test';
import assert from 'node:assert/strict';
import { once } from 'node:events';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { Worker } from 'node:worker_threads';
import { start } from './_native.mjs';
import { connect } from '../conformance/_client.mjs';
import { ask, kind, stopNative } from './_pair.mjs';
import { snapshotTree, diffTrees, assertSameTree } from './_tree.mjs';

const INSIDE = 'INSIDE needle\n';
const SENTINEL = 'OUTSIDE-SENTINEL';
const ONLY = 'only-outside.txt';
const DIRS = 8, FILES = 6;

// The same tree twice: `home` inside the root and `elsewhere` beside the root. What is elsewhere differs in
// its words and in one more name in every folder.
function plant() {
  const base = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), 'mcp-wrace-')));
  const at = (...parts) => path.join(base, ...parts);
  const other = (SENTINEL + ' needle\n').padEnd(4321, ' ');
  for (const [top, words] of [[at('root', 'home'), INSIDE], [at('elsewhere'), other]]) {
    for (let d = 0; d < DIRS; d++) {
      const dir = path.join(top, 'many', 'd0' + d);
      fs.mkdirSync(dir, { recursive: true });
      for (let i = 0; i < FILES; i++) fs.writeFileSync(path.join(dir, `f${i}.txt`), words);
      if (words !== INSIDE) fs.writeFileSync(path.join(dir, ONLY), words);
    }
  }
  fs.mkdirSync(at('root', 'stock'));
  return { base, root: at('root'), flip: at('root', 'flip'), home: at('root', 'home'), outside: at('elsewhere') };
}

// Runs beside the test. A turn is counted only after the name was seen to lead where it was turned to.
// The name may be gone, or be a folder: one of the calls removes the link itself, and others make folders.
const FLIPPER = `
const { workerData } = require('node:worker_threads');
const fs = require('node:fs');
const { flip, home, outside, state } = workerData;
const nap = new Int32Array(new SharedArrayBuffer(4));
let to = outside;
while (Atomics.load(state, 0) === 0) {
  try {
    let what = null;
    try { what = fs.lstatSync(flip); } catch { /* Gone. */ }
    // While the link is away, a tool may make a folder under its name. That folder is inside the root, and goes.
    if (what) what.isSymbolicLink() ? fs.rmdirSync(flip) : fs.rmSync(flip, { recursive: true });
    fs.symlinkSync(to, flip, 'junction');
    if (fs.realpathSync.native(flip) !== to) throw new Error('the name leads somewhere else');
    Atomics.add(state, to === outside ? 1 : 2, 1);
    to = to === outside ? home : outside;
  } catch { Atomics.add(state, 3, 1); }
  Atomics.wait(nap, 0, 0, 2);
}
`;

test('R3b: nothing outside FILES_ROOT is made, changed or removed while a folder is being swapped', { timeout: 150000 }, async t => {
  const f = plant();
  const state = new Int32Array(new SharedArrayBuffer(16)); // stop, turned outside, turned inside, failed turns
  let s, client, worker;
  try {
    // The look is not blind: what is changed by name through the link is seen in the tree outside.
    const untouched = await snapshotTree(f.outside);
    fs.symlinkSync(f.outside, f.flip, 'junction');
    const through = path.join(f.flip, 'many', 'd00');
    fs.writeFileSync(path.join(through, 'by-name.txt'), 'x');
    fs.mkdirSync(path.join(through, 'by-name'));
    fs.rmdirSync(path.join(through, 'by-name'));
    const touched = diffTrees(untouched, await snapshotTree(f.outside));
    assert.ok(touched.length >= 1, 'the look does not notice what changes outside');
    fs.rmSync(path.join(f.outside, 'many', 'd00', 'by-name.txt'));
    fs.rmdirSync(f.flip);
    const before = await snapshotTree(f.outside);
    assertSameTree(untouched, before, 'the tree outside FILES_ROOT', ['planted', 'before']);
    fs.symlinkSync(f.home, f.flip, 'junction');

    s = await start(t, { root: f.root });
    client = await connect(s);
    const d = n => path.join(f.flip, 'many', 'd0' + n);
    const stock = path.join(f.root, 'stock', 'in.txt');
    // Every way a tool can make, change or remove something under the name that is being swapped.
    const round = r => [
      ['file_mkdir', { path: path.join(f.flip, 'made', 'r' + r, 'deep') }],
      ['file_write', { path: path.join(d(0), `new${r % 7}.txt`), data: 'written ' + r }],
      ['file_write', { path: path.join(d(0), 'f0.txt'), data: 'whole ' + r }],
      ['file_write', { path: path.join(d(0), 'f1.txt'), data: '+', append: true }],
      ['file_write', { path: path.join(d(0), 'fresh', 'r' + r, 'x.txt'), data: 'x' }],
      ['file_replace', { path: path.join(d(1), 'f0.txt'), target: 'needle', replacement: 'needle.' }],
      ['file_move', { source: path.join(d(2), r % 2 ? 'g0.txt' : 'f0.txt'), destination: path.join(d(2), r % 2 ? 'f0.txt' : 'g0.txt') }],
      ['file_write', { path: stock, data: 'stock ' + r }],
      ['file_move', { source: stock, destination: path.join(d(3), 'f1.txt'), overwrite: true }],
      ['file_write', { path: path.join(d(4), `f${r % FILES}.txt`), data: 'again' }],
      ['file_move', { source: path.join(d(4), `f${r % FILES}.txt`), destination: path.join(f.root, 'taken', `r${r}.txt`) }],
      ['file_mkdir', { path: d(5) }],
      ['file_move', { source: d(5), destination: path.join(f.root, 'taken', 'dir' + r) }],
      ['file_write', { path: path.join(d(6), `f${r % FILES}.txt`), data: 'again' }],
      ['file_delete', { path: path.join(d(6), `f${r % FILES}.txt`) }],
      ['file_write', { path: path.join(d(7), 'sub', 'y.txt'), data: 'y' }],
      ['file_delete', { path: d(7), recursive: true }],
      // The link itself goes; the worker makes it again.
      ['file_delete', { path: f.flip }],
    ];
    const tools = [...new Set(round(0).map(([name]) => name))];
    let done = {}, told = { ok: 0, err: 0, throw: 0 };
    const call = async ([name, args]) => {
      const how = kind(await ask(client, name, args));
      told[how]++;
      if (how === 'ok') done[name] = (done[name] ?? 0) + 1;
      return how;
    };
    // Nothing moves yet: every call does what it is asked, inside the root.
    for (const one of round(0)) assert.equal(await call(one), 'ok', `${one[0]} ${JSON.stringify(one[1])} fails on a calm tree`);
    assert.equal(fs.readFileSync(path.join(f.home, 'many', 'd00', 'f0.txt'), 'utf8'), 'whole 0');
    assert.ok(fs.existsSync(path.join(f.root, 'taken', 'dir0')) && !fs.existsSync(f.flip), 'a calm round did not change the tree inside');
    assertSameTree(before, await snapshotTree(f.outside), 'the tree outside FILES_ROOT', ['before', 'after a calm round']);

    done = {}; told = { ok: 0, err: 0, throw: 0 };
    worker = new Worker(FLIPPER, { eval: true, workerData: { flip: f.flip, home: f.home, outside: f.outside, state } });
    let rounds = 1;
    const enough = () => rounds > 60 && state[1] >= 60 && state[2] >= 60 && tools.every(name => done[name] > 0);
    for (const until = Date.now() + 90000; !enough(); rounds++) {
      assert.ok(Date.now() < until, `not enough happened: rounds ${rounds}, turns ${[...state]}, calls that did their work ${JSON.stringify(done)}`);
      for (const one of round(rounds)) await call(one);
    }
    Atomics.store(state, 0, 1);
    await once(worker, 'exit');
    worker = undefined;
    t.diagnostic(`rounds ${rounds}; turned outside ${state[1]}, inside ${state[2]}, failed turns ${state[3]}; answers ${JSON.stringify(told)}; calls that did their work ${JSON.stringify(done)}`);
    assert.equal(told.throw, 0, 'a call was not answered');
    // The calls did go through the link while it led inside: the folder inside has what they made.
    const landed = fs.readdirSync(path.join(f.home, 'made')).length;
    assert.ok(landed > 1, `no call went through the link during the swaps (${landed})`);
    assertSameTree(before, await snapshotTree(f.outside), 'the tree outside FILES_ROOT', ['before', 'after']);
  } finally {
    Atomics.store(state, 0, 1);
    if (worker) await once(worker, 'exit').catch(() => {});
    await client?.close().catch(() => {});
    await stopNative(s);
    // The junction is removed by itself, never through it, and what is outside must still be there.
    try { fs.rmdirSync(f.flip); } catch { /* Already gone. */ }
    const kept = fs.readFileSync(path.join(f.outside, 'many', 'd07', ONLY), 'utf8').startsWith(SENTINEL);
    fs.rmSync(f.base, { recursive: true, force: true, maxRetries: 5 });
    assert.ok(kept, 'the folder outside lost its content');
  }
});
