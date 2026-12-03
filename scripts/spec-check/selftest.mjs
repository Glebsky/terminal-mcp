// Проверка сверки на испорченных примерах. Портит один файл рабочей копии, запускает сверку, возвращает файл как был.
// Каждый пример обязан уронить названное правило и не уронить остальные.
import fs from 'node:fs';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { repo } from './lib.mjs';

const cases = [
  { name: 'в части изменено одно слово', file: 'docs/spec/SPEC-011-R3.md', find: 'file_stat', replace: 'file_stats', expect: ['N2'] },
  { name: 'из части пропал абзац', file: 'docs/spec/BASELINE-010.md', find: /\r?\n### FR-2 [^\n]*\n/, replace: '\n', expect: ['N2'] },
  { name: 'ссылка ведёт в часть, где этого якоря нет', file: 'docs/spec/LOG-011-R3a.md', find: 'SPEC-011-R3.md#r3a-handles', replace: 'SPEC-011-rust-core-parity.md#r3a-handles', expect: ['N4'] },
  { name: 'якорь переименован', file: 'docs/spec/SPEC-011-differences.md', find: '<a id="boundaries"></a>', replace: '<a id="limits"></a>', expect: ['N2', 'N4'] },
  { name: 'файл длиннее предела', file: 'docs/spec/ROADMAP.md', find: /$/, replace: '\n' + 'x'.repeat(6000) + '\n', expect: ['N1', 'X'] },
  { name: 'в неделёном документе изменён текст', file: 'docs/spec/SPEC-021-agent-swarm.md', find: 'Рой агентов', replace: 'Рой агента', expect: ['X'] },
];

const run = () => {
  const r = spawnSync(process.execPath, ['spec-check.mjs'], { cwd: import.meta.dirname, encoding: 'utf8' });
  return [...r.stdout.matchAll(/^FAIL\s+(\S+)/gm)].map((m) => m[1]);
};

let bad = 0;
const clean = run();
console.log(`до порчи: ${clean.length ? 'FAIL ' + clean.join(',') : 'все правила PASS'}`);
if (clean.length) bad++;
for (const c of cases) {
  const full = path.join(repo, c.file);
  const before = fs.readFileSync(full);
  const text = before.toString('utf8');
  const mutated = text.replace(c.find, c.replace);
  let failed = [];
  try {
    if (mutated === text) throw new Error('пример не изменил файл');
    fs.writeFileSync(full, mutated);
    failed = run();
  } finally {
    fs.writeFileSync(full, before);
  }
  const ok = failed.length === c.expect.length && c.expect.every((x) => failed.includes(x));
  if (!ok) bad++;
  console.log(`${ok ? 'OK  ' : 'BAD '} ${c.name}: упали ${failed.join(',') || 'никакие'}; ожидалось ${c.expect.join(',')}`);
}
const after = run();
console.log(`после возврата файлов: ${after.length ? 'FAIL ' + after.join(',') : 'все правила PASS'}`);
if (after.length) bad++;
process.exit(bad ? 1 : 0);
