// The recorded answers of the old window manager (SPEC-025 FR-4). Every case of config.test.mjs and
// swarm-config.test.mjs was first run on that manager, its answer was written to tests/shell/golden/<file>.json,
// and the shell's Rust manager is held to those files. When an answer is meant to change, run the tests once with
// GOLDEN_UPDATE=1, read the diff of the file and commit it with the reason.
import fs from 'node:fs';
import path from 'node:path';
import assert from 'node:assert/strict';

const folder = path.resolve('tests/shell/golden');

export function golden(file) {
  const target = path.join(folder, `${file}.json`);
  const recorded = fs.existsSync(target) ? JSON.parse(fs.readFileSync(target, 'utf8')) : {};
  const updating = process.env.GOLDEN_UPDATE === '1';
  const counts = new Map();
  return {
    /** The answer must equal the recorded one; a case without a record fails, it is never recorded silently. */
    check(t, answer, label = t.name) {
      const turn = counts.get(label) ?? 0;
      counts.set(label, turn + 1);
      const key = turn === 0 ? label : `${label} #${turn + 1}`;
      if (updating) {
        recorded[key] = answer;
        fs.mkdirSync(folder, { recursive: true });
        const sorted = Object.fromEntries(Object.keys(recorded).sort().map((k) => [k, recorded[k]]));
        fs.writeFileSync(target, JSON.stringify(sorted, null, 2) + '\n');
        return;
      }
      assert.ok(key in recorded, `${file}: no recorded answer for "${key}"`);
      assert.deepEqual(answer, recorded[key], `${file}: "${key}" differs from the recorded answer`);
    },
  };
}