// SPEC-011 R3a: nothing outside FILES_ROOT is read, listed or described, also while a folder on the way is
// being swapped. This test has no oracle: the TS reference has the gap that is closed here, so only the Rust
// server is asked. A worker keeps turning a junction inside the root from a folder inside it to a folder
// outside of it and back, while every read-only file tool is asked about what is under that name. Whatever
// an answer is, it must hold nothing of what is outside.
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

const INSIDE = 'INSIDE needle\n';
const SENTINEL = 'OUTSIDE-SENTINEL';
const ONLY = 'only-outside.txt';
const OUTSIDE_SIZE = 54321; // No file inside has this size.
const DIRS = 12, FILES = 10;

// The same tree twice: `home` inside the root and `elsewhere` beside the root. What is elsewhere differs in
// its words, in the size of every file and in one more name in every folder.
function plant() {
  const base = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), 'mcp-race-')));
  const at = (...parts) => path.join(base, ...parts);
  const other = (SENTINEL + ' needle\n').padEnd(OUTSIDE_SIZE, ' ');
  for (const [top, words] of [[at('root', 'home'), INSIDE], [at('elsewhere'), other]]) {
    for (let d = 0; d < DIRS; d++) {
      const dir = path.join(top, 'many', 'd' + String(d).padStart(2, '0'));
      fs.mkdirSync(dir, { recursive: true });
      for (let i = 0; i < FILES; i++) fs.writeFileSync(path.join(dir, `f${i}.txt`), words);
      if (words !== INSIDE) fs.writeFileSync(path.join(dir, ONLY), words);
    }
  }
  fs.symlinkSync(at('root', 'home'), at('root', 'flip'), 'junction');
  return { base, root: at('root'), flip: at('root', 'flip'), home: at('root', 'home'), outside: at('elsewhere') };
}

// Runs beside the test. A turn is counted only after the name was seen to lead where it was turned to.
const FLIPPER = `
const { workerData } = require('node:worker_threads');
const fs = require('node:fs');
const { flip, home, outside, state } = workerData;
const nap = new Int32Array(new SharedArrayBuffer(4));
let to = outside;
while (Atomics.load(state, 0) === 0) {
  try {
    let there = true;
    try { fs.lstatSync(flip); } catch { there = false; }
    if (there) fs.rmdirSync(flip);
    fs.symlinkSync(to, flip, 'junction');
    if (fs.realpathSync.native(flip) !== to) throw new Error('the name leads somewhere else');
    Atomics.add(state, to === outside ? 1 : 2, 1);
    to = to === outside ? home : outside;
  } catch { Atomics.add(state, 3, 1); }
  Atomics.wait(nap, 0, 0, 2);
}
`;

test('R3a: nothing outside FILES_ROOT is read, listed or described while a folder is being swapped', { timeout: 120000 }, async t => {
  const f = plant();
  const state = new Int32Array(new SharedArrayBuffer(16)); // stop, turned outside, turned inside, failed turns
  let s, client, worker;
  try {
    s = await start(t, { root: f.root });
    client = await connect(s);
    const file = path.join(f.flip, 'many', 'd00', 'f0.txt');
    const calls = [
      ['file_search', { path: f.flip, query: 'needle', max_results: 1000 }],
      ['file_search', { path: f.flip, pattern: '*.txt', max_results: 1000 }],
      ['file_list', { path: f.flip, recursive: true, max_entries: 1000 }],
      // Short enough to be over before the next turn: the long listing above seldom is, and is then refused.
      ['file_list', { path: path.dirname(file) }],
      ['file_read', { path: file }],
      ['file_read', { path: file, encoding: 'base64' }],
      ['file_stat', { path: file }],
      ['file_stat', { path: f.flip }],
      ['workspace_set_cwd', { path: path.join(f.flip, 'many') }],
    ];
    const tools = [...new Set(calls.map(([name]) => name))];
    let leaks = [], inside = {}, told = { ok: 0, err: 0, throw: 0 };
    const marks = [SENTINEL, Buffer.from(SENTINEL).toString('base64').slice(0, 20), ONLY, f.outside, JSON.stringify(f.outside).slice(1, -1), `(${OUTSIDE_SIZE} >`];
    const sizes = value => value && typeof value === 'object'
      ? Object.entries(value).flatMap(([key, inner]) => key === 'size' || key === 'bytes_read' ? [inner] : sizes(inner)) : [];
    // An answer that is whole and from inside the root.
    const whole = {
      file_search: (b, args) => b.results.length > 0 && (!args.query || b.results.every(r => r.snippet === INSIDE.trim())),
      file_list: b => b.entries.some(e => e.size === INSIDE.length),
      file_read: (b, args) => (args.encoding ? Buffer.from(b.data, 'base64').toString() : b.data) === INSIDE,
      // The junction itself is described only while it leads to the folder inside.
      file_stat: b => b.type === 'file' ? b.size === INSIDE.length : b.type === 'symlink' && b.link_target === f.home,
      workspace_set_cwd: () => true,
    };
    function judge(name, args, answer) {
      const how = kind(answer);
      told[how]++;
      const text = answer.thrown ?? answer.result.content.map(part => part.text ?? '').join('\n');
      const found = marks.filter(mark => text.includes(mark));
      let parsed;
      try { parsed = JSON.parse(text); } catch { /* A refusal is plain text. */ }
      if (sizes(parsed).includes(OUTSIDE_SIZE)) found.push(`size ${OUTSIDE_SIZE}`);
      if (found.length) leaks.push({ name, args, found, text: text.slice(0, 240) });
      const good = how === 'ok' && found.length === 0 && whole[name](parsed, args);
      if (good) inside[name] = (inside[name] ?? 0) + 1;
      return good;
    }
    // The look is not blind: an answer made of what is outside is noticed, by its words, its name and its size.
    const made = data => ({ result: { content: [{ type: 'text', text: JSON.stringify(data) }] } });
    const elsewhere = fs.readFileSync(path.join(f.outside, 'many', 'd00', 'f0.txt'), 'utf8');
    judge('file_read', {}, made({ data: elsewhere, size: 1 }));
    judge('file_read', { encoding: 'base64' }, made({ data: Buffer.from(elsewhere).toString('base64'), size: 1 }));
    judge('file_list', {}, made({ entries: [{ path: 'x\\' + ONLY, size: 1 }] }));
    judge('file_stat', {}, made({ type: 'file', size: OUTSIDE_SIZE }));
    assert.equal(leaks.length, 4, 'the look does not notice what is outside');
    // Nothing moves yet: every tool answers, and from inside.
    leaks = []; inside = {}; told = { ok: 0, err: 0, throw: 0 };
    for (const [name, args] of calls) assert.ok(judge(name, args, await ask(client, name, args)), `${name} does not answer from inside a calm tree`);
    assert.deepEqual(leaks, []);
    inside = {}; told = { ok: 0, err: 0, throw: 0 };
    worker = new Worker(FLIPPER, { eval: true, workerData: { flip: f.flip, home: f.home, outside: f.outside, state } });
    let rounds = 0;
    const enough = () => rounds >= 120 && state[1] >= 60 && state[2] >= 60 && tools.every(name => inside[name] > 0);
    for (const until = Date.now() + 60000; !enough() && leaks.length < 20; rounds++) {
      assert.ok(Date.now() < until, `not enough happened: rounds ${rounds}, turns ${[...state]}, whole answers ${JSON.stringify(inside)}, leaks ${leaks.length}`);
      for (const [name, args] of calls) judge(name, args, await ask(client, name, args));
    }
    Atomics.store(state, 0, 1);
    await once(worker, 'exit');
    worker = undefined;
    t.diagnostic(`rounds ${rounds}; turned outside ${state[1]}, inside ${state[2]}, failed turns ${state[3]}; answers ${JSON.stringify(told)}; whole answers from inside ${JSON.stringify(inside)}; leaks ${leaks.length}`);
    assert.deepEqual(leaks.slice(0, 3), [], `${leaks.length} answers hold something from outside FILES_ROOT`);
  } finally {
    Atomics.store(state, 0, 1);
    if (worker) await once(worker, 'exit').catch(() => {});
    await client?.close().catch(() => {});
    await stopNative(s);
    // The junction is removed by itself, never through it, and what is outside must still be there.
    try { fs.rmdirSync(f.flip); } catch { /* Already gone. */ }
    const kept = fs.readFileSync(path.join(f.outside, 'many', 'd00', ONLY), 'utf8').startsWith(SENTINEL);
    fs.rmSync(f.base, { recursive: true, force: true, maxRetries: 5 });
    assert.ok(kept, 'the folder outside lost its content');
  }
});
