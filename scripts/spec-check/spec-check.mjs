// Сверка набора docs/spec для шага 0.3. Только читает. Запуск: node spec-check.mjs
// SPEC_REPO: папка проверяемой копии. SPEC_BASE: коммит с исходным текстом четырёх файлов.
import fs from 'node:fs';
import path from 'node:path';
import { repo, git, showBase, existsWork, readWork, readWorkRaw, links, splitTarget, resolveFrom, anchorSet, chars } from './lib.mjs';
import { BASE, LIMIT, DIR, families, partsOf, expectedFiles, handEdited } from './manifest.mjs';
import { cut, norm, canon, stripHeader, explicitIds } from './family.mjs';

const results = [];
function rule(id, title, fn) {
  const fails = [];
  const notes = [];
  try { fn((m) => fails.push(m), (m) => notes.push(m)); } catch (e) { fails.push('проверка не выполнилась: ' + e.message); }
  results.push({ id, title, fails, notes });
}
const firstDiff = (a, b) => {
  const A = a.split('\n');
  const B = b.split('\n');
  for (let i = 0; i < Math.max(A.length, B.length); i++) {
    if (A[i] !== B[i]) return `строка ${i + 1}: было «${(A[i] ?? '<нет>').slice(0, 90)}», стало «${(B[i] ?? '<нет>').slice(0, 90)}»`;
  }
  return 'различий нет';
};

const onDisk = fs.readdirSync(path.join(repo, DIR)).filter((f) => f.endsWith('.md')).map((f) => DIR + f).sort();

rule('S', 'состав набора: ровно объявленные файлы', (fail, note) => {
  const want = expectedFiles();
  for (const f of want) if (!onDisk.includes(f)) fail(`нет файла ${f}`);
  for (const f of onDisk) if (!want.includes(f)) fail(`лишний файл ${f}`);
  note(`в наборе ${onDisk.length} файлов, объявлено ${want.length}`);
});

rule('N1', `каждый файл набора не длиннее ${LIMIT} знаков`, (fail, note) => {
  let max = ['', 0];
  for (const f of onDisk) {
    const n = chars(readWorkRaw(f));
    if (n > max[1]) max = [f, n];
    if (n > LIMIT) fail(`${f}: ${n} знаков`);
  }
  note(`самый длинный: ${max[0]}, ${max[1]} знаков (считаются знаки файла на диске, перевод строки CRLF идёт за два)`);
});

rule('N2', 'части по объявленному порядку разделов равны исходному тексту (кроме строк-заголовков и адресов ссылок)', (fail, note) => {
  for (const fam of families) {
    const origSegs = cut(showBase(BASE, fam.orig), fam.segments);
    const bodies = new Map();
    let ok = true;
    for (const part of partsOf(fam)) {
      if (!existsWork(part)) { fail(`${fam.orig}: нет части ${part}`); ok = false; continue; }
      const s = stripHeader(readWork(part));
      if (!s.ok) { fail(`${part}: ${s.why}`); ok = false; continue; }
      try { bodies.set(part, cut(s.body, fam.segments.filter((x) => x.part === part))); } catch (e) { fail(`${part}: ${e.message}`); ok = false; }
    }
    if (!ok) continue;
    const taken = new Map();
    let same = 0;
    for (const seg of origSegs) {
      const k = taken.get(seg.part) || 0;
      taken.set(seg.part, k + 1);
      const got = norm(canon(bodies.get(seg.part)[k].text, seg.part));
      const want = norm(canon(seg.text, fam.orig));
      if (got === want) same++;
      else fail(`${seg.part}, раздел «${seg.start ?? 'начало'}»: ${firstDiff(want, got)}`);
    }
    note(`${fam.orig}: ${same} из ${origSegs.length} разделов дословно, частей ${partsOf(fam).length}`);
  }
});

rule('N3', 'деление только по готовым разделам: заголовок или якорь на своей строке, перед ним пустая строка', (fail, note) => {
  let n = 0;
  for (const fam of families) {
    const text = showBase(BASE, fam.orig);
    for (const seg of cut(text, fam.segments)) {
      if (seg.start === null) continue;
      n++;
      if (!/^(#{1,6} .+|<a id="[^"]+"><\/a>)$/.test(seg.start)) fail(`${fam.orig}: «${seg.start}» не заголовок и не якорь`);
      if (text.slice(seg.index - 2, seg.index) !== '\n\n') fail(`${fam.orig}: перед «${seg.start}» нет пустой строки`);
      const fences = (text.slice(0, seg.index).match(/^(```|~~~)/gm) || []).length;
      if (fences % 2) fail(`${fam.orig}: «${seg.start}» стоит внутри блока кода`);
    }
  }
  note(`разрезов: ${n}`);
});

const allDocs = git('ls-files', '-co', '--exclude-standard', '-z', '--', '*.md').split('\0').filter(Boolean).filter(existsWork);

rule('N4', 'ссылки ведут к существующим файлам и якорям; явные якоря четырёх файлов на месте', (fail, note) => {
  const cache = new Map();
  const anchorsOf = (f) => { if (!cache.has(f)) cache.set(f, anchorSet(readWork(f))); return cache.get(f); };
  let total = 0;
  for (const f of allDocs) {
    for (const l of links(readWork(f))) {
      total++;
      const { p, frag } = splitTarget(l.target);
      const file = p ? resolveFrom(f, p) : f;
      if (!existsWork(file)) { fail(`${f}:${l.line}: ${l.target}: нет файла`); continue; }
      if (frag && /\.md$/i.test(file) && !anchorsOf(file).has(decodeURIComponent(frag))) fail(`${f}:${l.line}: ${l.target}: нет якоря`);
    }
  }
  note(`относительных ссылок: ${total} в ${allDocs.length} документах`);
  for (const fam of families) {
    const want = explicitIds(showBase(BASE, fam.orig));
    const got = partsOf(fam).filter(existsWork).flatMap((part) => explicitIds(readWork(part)));
    for (const id of want) {
      const k = got.filter((x) => x === id).length;
      if (k !== 1) fail(`${fam.orig}: якорь ${id} встречается в частях ${k} раз`);
    }
    for (const id of got) if (!want.includes(id)) fail(`${fam.orig}: в частях появился новый якорь ${id}`);
  }
  for (const fam of families.filter((x) => !partsOf(x).includes(x.orig))) {
    const name = path.posix.basename(fam.orig).replace(/\./g, '\\.');
    let out = '';
    try { out = git('grep', '--untracked', '-n', '-I', '-E', `(^|[^-A-Za-z0-9_])${name}`, '--', '.', ':!package-lock.json'); } catch { out = ''; }
    const lines = out.split('\n').filter(Boolean);
    note(`прежнее имя ${path.posix.basename(fam.orig)} упомянуто в ${lines.length} строках: ${[...new Set(lines.map((x) => x.split(':').slice(0, 2).join(':')))].join(', ') || 'нигде'}`);
  }
});

rule('N5', 'изменены только документы; аудиты не изменены', (fail, note) => {
  note('сама сверка в scripts/spec-check/ под правило не считается: она добавлена отдельным коммитом после деления');
  const changed = git('diff', '--name-only', BASE).split('\n').filter(Boolean);
  const untracked = git('ls-files', '-o', '--exclude-standard').split('\n').filter(Boolean);
  const known = /^desktop\/icon\.old\.(ico|png|svg)\.bak$/;
  for (const f of [...changed, ...untracked]) {
    if (f.startsWith('docs/audit/')) fail(`изменён аудит ${f}`);
    else if (known.test(f)) note(`вне git, записано в долгах: ${f}`);
    else if (f.startsWith('scripts/spec-check/')) continue;
    else if (!/\.md$/i.test(f)) fail(`изменён не документ: ${f}`);
  }
  note(`изменено относительно ${BASE}: ${changed.length} файлов, новых вне индекса: ${untracked.filter((f) => !known.test(f)).length}`);
});

rule('X', 'остальные документы отличаются от исходных только адресами ссылок', (fail, note) => {
  const baseDocs = git('ls-tree', '-r', '--name-only', BASE).split('\n').filter((f) => /\.md$/i.test(f));
  const partFiles = families.flatMap(partsOf);
  let same = 0;
  for (const f of baseDocs) {
    if (families.some((x) => x.orig === f) || partFiles.includes(f)) continue;
    if (!existsWork(f)) { fail(`пропал документ ${f}`); continue; }
    const a = canon(showBase(BASE, f), f);
    const b = canon(readWork(f), f);
    if (a === b) { same++; continue; }
    const A = a.split('\n');
    const B = new Set(b.split('\n'));
    const gone = A.filter((x) => !B.has(x)).length;
    if (handEdited.includes(f)) note(`${f}: объявленная правка руками, изменённых строк исходного текста: ${gone}`);
    else fail(`${f}: ${firstDiff(a, b)}`);
  }
  note(`без отличий, кроме адресов: ${same} документов`);
});

let bad = 0;
for (const r of results) {
  if (r.fails.length) bad++;
  console.log(`${r.fails.length ? 'FAIL' : 'PASS'}  ${r.id.padEnd(3)} ${r.title}`);
  r.fails.slice(0, 12).forEach((m) => console.log(`        - ${m}`));
  if (r.fails.length > 12) console.log(`        … и ещё ${r.fails.length - 12}`);
  r.notes.forEach((m) => console.log(`        · ${m}`));
}
console.log(`\n${bad ? 'СВЕРКА НЕ ПРОЙДЕНА' : 'СВЕРКА ПРОЙДЕНА'}: правил ${results.length}, с ошибками ${bad}. Копия: ${repo}. Исходный текст: ${BASE}. HEAD: ${git('rev-parse', '--short', 'HEAD').trim()}`);
process.exit(bad ? 1 : 0);
