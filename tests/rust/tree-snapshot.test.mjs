// SPEC-011 R3b, the first task of the step: the comparison of TS and Rust also compares what is left on
// disk. This file proves the comparison itself: trees planted the same way are equal, and every kind of
// difference a mutating tool can cause is seen and named. It starts no server and needs no Rust binary.
import test from 'node:test';
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { snapshotTree, diffTrees, assertSameTree } from './_tree.mjs';

const sha = data => createHash('sha256').update(data).digest('hex');
const where = diff => `${diff.path}: ${diff.field}`;
// A junction is removed as the directory entry it is; elsewhere the link is a file entry.
const dropLink = link => (process.platform === 'win32' ? fs.rmdir(link) : fs.unlink(link));

// A root and a folder outside it, planted the same way every time and removed after the test.
async function plant(t) {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), 'mcp-tree-'));
  const outside = await fs.mkdtemp(path.join(os.tmpdir(), 'mcp-tree-out-'));
  const at = (...parts) => path.join(root, ...parts);
  t.after(async () => {
    await fs.chmod(at('ro.txt'), 0o666).catch(() => {});
    for (const dir of [root, outside]) await fs.rm(dir, { recursive: true, force: true, maxRetries: 4 });
  });
  const put = async (rel, data) => { await fs.mkdir(path.dirname(at(rel)), { recursive: true }); await fs.writeFile(at(rel), data); };
  await put('a.txt', 'Привет, ёж!\n');
  await put('b.bin', Buffer.from([0x00, 0xff, 0x80, 0x41]));
  await put('empty.txt', '');
  await put('sub/deep/05.txt', 'five');
  await put('данные/файл с пробелом.txt', 'данные');
  await put('ro.txt', 'read only'); await fs.chmod(at('ro.txt'), 0o444);
  await fs.mkdir(at('empty-dir'));
  await fs.writeFile(path.join(outside, 'sentinel.txt'), 'OUTSIDE_ONLY');
  await fs.mkdir(path.join(outside, 'other'));
  // One file with two names: one inside the root, one outside it.
  await fs.writeFile(path.join(outside, 'twin.txt'), 'two names');
  await fs.link(path.join(outside, 'twin.txt'), at('twin.txt'));
  // Junctions need no privilege on Windows. One stays inside the root, one leaves it.
  await fs.symlink(at('sub'), at('link-in'), 'junction');
  await fs.symlink(outside, at('link-out'), 'junction');
  const shot = () => snapshotTree(root, { marks: { '<OUTSIDE>': outside } });
  return { root, outside, at, shot };
}

test('two trees planted the same way give the same snapshot', async t => {
  const one = await plant(t), two = await plant(t);
  const [left, right] = [await one.shot(), await two.shot()];
  assert.deepEqual(diffTrees(left, right), []);
  assert.deepEqual(left, right);
  assertSameTree(left, right);

  // What a snapshot says about an entry of each kind.
  const entry = name => left.find(e => e.path === name);
  const none = { size: null, sha256: null, readonly: null, names: null, target: null };
  assert.deepEqual(entry('a.txt'),
    { path: 'a.txt', type: 'file', size: 20, sha256: sha('Привет, ёж!\n'), readonly: false, names: 1, target: null });
  assert.deepEqual(entry('empty.txt'),
    { path: 'empty.txt', type: 'file', size: 0, sha256: sha(''), readonly: false, names: 1, target: null });
  assert.deepEqual(entry('ro.txt'),
    { path: 'ro.txt', type: 'file', size: 9, sha256: sha('read only'), readonly: true, names: 1, target: null });
  assert.deepEqual(entry('twin.txt'),
    { path: 'twin.txt', type: 'file', size: 9, sha256: sha('two names'), readonly: false, names: 2, target: null });
  assert.deepEqual(entry('empty-dir'), { path: 'empty-dir', type: 'dir', ...none, readonly: false });
  assert.deepEqual(entry('link-in'), { path: 'link-in', type: 'link', ...none, target: '<ROOT>/sub' });
  assert.deepEqual(entry('link-out'), { path: 'link-out', type: 'link', ...none, target: '<OUTSIDE>' });
  assert.equal(entry('данные/файл с пробелом.txt').sha256, sha('данные'));
  assert.deepEqual(left.map(e => e.path), [...left.map(e => e.path)].sort(), 'the entries are not sorted by path');
  assert.equal(left.some(e => /^link-(in|out)\//.test(e.path)), false, 'a link was followed');

  // A folder the snapshot was not told about keeps its own spelling, so the two trees differ there:
  // nothing is made equal silently.
  const bare = [await snapshotTree(one.root), await snapshotTree(two.root)];
  assert.deepEqual(diffTrees(...bare).map(where), ['link-out: target']);
});

test('every kind of difference between two trees is seen and named', async t => {
  const cases = [
    ['a changed byte', f => fs.writeFile(f.at('b.bin'), Buffer.from([0x00, 0xff, 0x80, 0x42])), ['b.bin: sha256']],
    ['an appended byte', f => fs.appendFile(f.at('a.txt'), '!'), ['a.txt: size', 'a.txt: sha256']],
    ['a new file', f => fs.writeFile(f.at('sub', 'new.txt'), 'n'), ['sub/new.txt: entry']],
    ['a removed file', f => fs.rm(f.at('sub', 'deep', '05.txt')), ['sub/deep/05.txt: entry']],
    ['a new folder', f => fs.mkdir(f.at('sub', 'made')), ['sub/made: entry']],
    ['a file where a folder was', async f => { await fs.rmdir(f.at('empty-dir')); await fs.writeFile(f.at('empty-dir'), ''); },
      ['empty-dir: type', 'empty-dir: size', 'empty-dir: sha256', 'empty-dir: names']],
    ['a lost read-only mark', f => fs.chmod(f.at('ro.txt'), 0o666), ['ro.txt: readonly']],
    ['a second name that is gone', f => fs.rm(path.join(f.outside, 'twin.txt')), ['twin.txt: names']],
    // What a swap through a temporary file does to a file with two names: same bytes, another file.
    ['a file put in place of one with two names', async f => { await fs.rm(f.at('twin.txt')); await fs.writeFile(f.at('twin.txt'), 'two names'); },
      ['twin.txt: names']],
    ['a link that leads elsewhere', async f => { await dropLink(f.at('link-out')); await fs.symlink(path.join(f.outside, 'other'), f.at('link-out'), 'junction'); },
      ['link-out: target']],
    ['a folder where a link was', async f => { await dropLink(f.at('link-in')); await fs.mkdir(f.at('link-in')); },
      ['link-in: type', 'link-in: readonly', 'link-in: target']],
    ['a moved file', f => fs.rename(f.at('a.txt'), f.at('sub', 'a.txt')), ['a.txt: entry', 'sub/a.txt: entry']],
  ];
  for (const [what, change, expected] of cases) {
    const left = await plant(t), right = await plant(t);
    await change(right);
    const diffs = diffTrees(await left.shot(), await right.shot());
    assert.deepEqual(diffs.map(where), expected, what);
  }
});

test('times are not part of a snapshot', async t => {
  const f = await plant(t);
  const before = await f.shot();
  const past = new Date('2001-02-03T04:05:06Z');
  await fs.utimes(f.at('a.txt'), past, past);
  await fs.utimes(f.at('sub'), past, past);
  assert.deepEqual(await f.shot(), before);
});

test('entries a test names are left out with everything under them', async t => {
  const f = await plant(t);
  const shot = await snapshotTree(f.root, { skip: name => name === 'sub' || name.startsWith('empty') });
  assert.deepEqual(shot.map(e => e.path),
    ['a.txt', 'b.bin', 'link-in', 'link-out', 'ro.txt', 'twin.txt', 'данные', 'данные/файл с пробелом.txt']);
});

// The control case: a comparison that cannot fail proves nothing.
test('the comparison fails on trees that differ, and says where', async t => {
  const left = await plant(t), right = await plant(t);
  await fs.writeFile(right.at('sub', 'deep', '05.txt'), 'FIVE');
  await fs.writeFile(right.at('extra.txt'), 'x');
  const [ts, rust] = [await left.shot(), await right.shot()];
  assert.throws(() => assertSameTree(ts, rust, 'after file_write', ['TS', 'Rust']), error => {
    assert.match(error.message, /^after file_write: 2 differences\n/);
    assert.match(error.message, /\n {2}extra\.txt: entry TS=none Rust=file\n/);
    assert.match(error.message, /\n {2}sub\/deep\/05\.txt: sha256 TS=[0-9a-f]{64} Rust=[0-9a-f]{64}$/);
    return true;
  });
  // The same call on equal trees passes: the failure above is caused by the difference alone.
  assertSameTree(ts, await left.shot(), 'the tree nothing was done to', ['before', 'after']);
});
