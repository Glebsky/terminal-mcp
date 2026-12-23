// The recorded answers of the reference manager (SPEC-025 FR-4). The shell's Rust manager is held to them: every
// case below was first run on the old manager of the previous window, its answer was written to
// tests/shell/golden/<file>.json, and from then on the Rust manager is compared with the file.
// Record again (only when a case is added or an answer is meant to change) with GOLDEN_RECORD=1.
import fs from 'node:fs';
import path from 'node:path';
import assert from 'node:assert/strict';

const folder = path.resolve('tests/shell/golden');

export function golden(file) {
  const target = path.join(folder, `${file}.json`);
  const recorded = fs.existsSync(target) ? JSON.parse(fs.readFileSync(target, 'utf8')) : {};
  const recording = process.env.GOLDEN_RECORD === '1';
  const counts = new Map();
  return {
    /** The answer of the Rust manager must equal the recorded one; a missing record is a failure. */
    check(t, seen, label = t.name) {
      const turn = counts.get(label) ?? 0;
      counts.set(label, turn + 1);
      const key = turn === 0 ? label : `${label} #${turn + 1}`;
      if (recording) {
        recorded[key] = seen.reference;
        fs.mkdirSync(folder, { recursive: true });
        const sorted = Object.fromEntries(Object.keys(recorded).sort().map((k) => [k, recorded[k]]));
        fs.writeFileSync(target, JSON.stringify(sorted, null, 2) + '\n');
        return;
      }
      assert.ok(key in recorded, `${file}: no recorded answer for "${key}"`);
      assert.deepEqual(seen.shell, recorded[key], `${file}: "${key}" differs from the recorded answer`);
    },
  };
}