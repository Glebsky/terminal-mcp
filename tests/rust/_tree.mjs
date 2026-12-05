// The state of a tree on disk, for the tests that compare what the TS reference and the Rust server leave
// behind (SPEC-011 R3b). Two trees planted the same way in different temp folders give equal snapshots:
// times and file ids are not part of one, and the root is written as <ROOT>. Nothing else is made equal.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import fs from 'node:fs/promises';
import path from 'node:path';

const FIELDS = ['type', 'size', 'sha256', 'readonly', 'names', 'target'];
const fold = text => (process.platform === 'win32' ? text.toLowerCase() : text);
const slashed = text => text.split(path.sep).join('/');

// Where an absolute link target is, counted from the folder that holds it: "<ROOT>/sub". A target in none
// of the known folders keeps its own spelling.
function marked(target, known) {
  const plain = path.resolve(target);
  for (const [mark, dir] of known) {
    const base = path.resolve(dir);
    if (fold(plain) === fold(base)) return mark;
    if (fold(plain).startsWith(fold(base) + path.sep)) return mark + slashed(plain.slice(base.length));
  }
  return target;
}

/**
 * Every entry under `root`, sorted by path; links are described and never followed:
 * `{ path, type: 'file' | 'dir' | 'link' | 'other', size, sha256, readonly, names, target }`.
 * `names` is how many names a file has (hard links), `target` is where a link leads.
 * `skip(path)` leaves an entry out with everything under it. `marks` names other folders a link may lead
 * to, for example `{ '<OUTSIDE>': dir }`; the root itself is always `<ROOT>`.
 */
export async function snapshotTree(root, { skip = () => false, marks = {} } = {}) {
  // The longest folder first, so a folder inside another one is told from it.
  const known = [['<ROOT>', root], ...Object.entries(marks)].sort((l, r) => r[1].length - l[1].length);
  const out = [];
  async function walk(rel) {
    for (const entry of await fs.readdir(path.join(root, rel))) {
      const name = rel ? `${rel}/${entry}` : entry;
      if (skip(name)) continue;
      const full = path.join(root, name);
      const stat = await fs.lstat(full);
      const item = { path: name, type: 'other', size: null, sha256: null, readonly: null, names: null, target: null };
      if (stat.isSymbolicLink()) {
        item.type = 'link';
        const target = await fs.readlink(full);
        item.target = path.isAbsolute(target) ? marked(target, known) : slashed(target);
      } else if (stat.isDirectory()) {
        item.type = 'dir';
        item.readonly = (stat.mode & 0o200) === 0;
      } else if (stat.isFile()) {
        item.type = 'file';
        item.size = stat.size;
        item.sha256 = createHash('sha256').update(await fs.readFile(full)).digest('hex');
        item.readonly = (stat.mode & 0o200) === 0;
        item.names = stat.nlink;
      }
      out.push(item);
      if (item.type === 'dir') await walk(name);
    }
  }
  await walk('');
  return out.sort((l, r) => (l.path < r.path ? -1 : l.path > r.path ? 1 : 0));
}

/**
 * How two snapshots differ: `{ path, field, left, right }` for every field of every entry that is not
 * the same, in the order of the paths. An entry that only one side has is the field `entry`, with its
 * type on that side and `null` on the other. Empty when the snapshots are equal.
 */
export function diffTrees(left, right) {
  const [a, b] = [left, right].map(shot => new Map(shot.map(entry => [entry.path, entry])));
  const diffs = [];
  for (const at of [...new Set([...a.keys(), ...b.keys()])].sort()) {
    const [l, r] = [a.get(at), b.get(at)];
    if (!l || !r) { diffs.push({ path: at, field: 'entry', left: l?.type ?? null, right: r?.type ?? null }); continue; }
    for (const field of FIELDS) if (l[field] !== r[field]) diffs.push({ path: at, field, left: l[field], right: r[field] });
  }
  return diffs;
}

/** Fails with the differences, at most twenty of them, one on a line: `sub/a.txt: sha256 TS=... Rust=...`. */
export function assertSameTree(left, right, what = 'the two trees', sides = ['left', 'right']) {
  const diffs = diffTrees(left, right);
  if (!diffs.length) return;
  const show = value => (value === null ? 'none' : String(value));
  const lines = diffs.slice(0, 20).map(d => `${d.path}: ${d.field} ${sides[0]}=${show(d.left)} ${sides[1]}=${show(d.right)}`);
  if (diffs.length > lines.length) lines.push(`... and ${diffs.length - lines.length} more`);
  assert.fail(`${what}: ${diffs.length} difference${diffs.length === 1 ? '' : 's'}\n  ${lines.join('\n  ')}`);
}
