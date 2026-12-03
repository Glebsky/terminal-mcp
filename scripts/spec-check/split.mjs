// Деление четырёх длинных файлов по manifest.mjs. Текст частей берётся из коммита BASE, поэтому повторный запуск даёт то же.
// node split.mjs --dry покажет, что будет записано; без --dry пишет в рабочую копию. Ничего не коммитит.
import fs from 'node:fs';
import path from 'node:path';
import { repo, git, showBase, existsWork, readWork, readWorkRaw, chars } from './lib.mjs';
import { BASE, LIMIT, families, partsOf } from './manifest.mjs';
import { cut, norm, ownerMap, makeRewriter, buildHeader } from './family.mjs';

const dry = process.argv.includes('--dry');
const owners = new Map();
const origTexts = new Map();
for (const fam of families) {
  const t = showBase(BASE, fam.orig);
  origTexts.set(fam.orig, t);
  owners.set(fam.orig, ownerMap(fam, t));
  const parts = partsOf(fam);
  const alreadySplit = parts.filter((p) => p !== fam.orig).some(existsWork);
  if (!alreadySplit && existsWork(fam.orig) && readWork(fam.orig) !== t) throw new Error(`${fam.orig} в рабочей копии отличается от ${BASE}: сначала разобраться с этой правкой`);
}
const rewrite = makeRewriter(owners);

const writes = [];
for (const fam of families) {
  const segs = cut(origTexts.get(fam.orig), fam.segments);
  for (const part of partsOf(fam)) {
    let n = 0;
    const body = segs.filter((s) => s.part === part).map((s) => {
      const r = rewrite(norm(s.text), part, fam.orig);
      n += r.count;
      return r.text;
    }).join('\n');
    const h = fam.headers[part];
    if (!h) throw new Error(`нет строк-заголовков для ${part}`);
    const block = buildHeader(h.text);
    let text;
    if (h.afterTitle) {
      const m = /^# [^\n]*\n\n/.exec(body);
      if (!m) throw new Error(`${part}: в начале нет заголовка первого уровня`);
      text = m[0] + block + body.slice(m[0].length);
    } else text = block + body;
    writes.push({ file: part, out: text.replace(/\n/g, '\r\n'), links: n, kind: 'часть' });
  }
}

const familyFiles = new Set(families.flatMap((f) => [f.orig, ...partsOf(f)]));
const docs = git('ls-files', '-z', '--', '*.md').split('\0').filter(Boolean).filter(existsWork).filter((f) => !familyFiles.has(f));
for (const f of docs) {
  const raw = readWorkRaw(f);
  const r = rewrite(raw, f);
  if (!r.count) continue;
  if (f.startsWith('docs/audit/')) throw new Error(`аудит ${f} ссылается на делёный файл: аудиты менять нельзя`);
  writes.push({ file: f, out: r.text, links: r.count, kind: 'ссылки' });
}

const removals = families.filter((f) => !partsOf(f).includes(f.orig)).map((f) => f.orig).filter(existsWork);

for (const w of writes) {
  const n = chars(w.out);
  console.log(`${w.kind.padEnd(6)} ${w.file.padEnd(44)} ${String(n).padStart(6)} знаков${w.kind === 'часть' && n > LIMIT ? '  ДЛИННЕЕ ПРЕДЕЛА' : ''}  перенаправлено ссылок: ${w.links}`);
  if (!dry) fs.writeFileSync(path.join(repo, w.file), w.out);
}
for (const f of removals) {
  console.log(`убран  ${f} (его текст целиком в частях)`);
  if (!dry) fs.rmSync(path.join(repo, f));
}
console.log(dry ? '\nПробный запуск: ничего не записано.' : '\nЗаписано в рабочую копию. Коммита нет.');
