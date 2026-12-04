// Разовое доказательство шага 0.3: коммит SPLIT есть дословное деление четырёх длинных файлов коммита BASE.
// Читает только объекты git двух закреплённых коммитов, поэтому будущие правки набора его не меняют.
// Нужна история git: в мелкой копии (fetch-depth 1) этих коммитов нет, и проверка честно говорит, что пропущена.
import { git, toLF, sizeOf, isDoc, makeSnap } from './lib.mjs';
import { checkLinks } from './rules.mjs';
import { BASE, SPLIT, LIMIT, DIR, families, partsOf, expectedFiles, handEdited } from './manifest.mjs';
import { cut, norm, canon, stripHeader, explicitIds } from './family.mjs';

export { BASE, SPLIT };

export function gitReader() {
  const texts = new Map();
  const trees = new Map();
  return {
    available() {
      try { git('cat-file', '-e', `${BASE}^{commit}`); git('cat-file', '-e', `${SPLIT}^{commit}`); return true; } catch { return false; }
    },
    tree(c) {
      if (!trees.has(c)) trees.set(c, git('ls-tree', '-r', '--name-only', '-z', c).split('\0').filter(Boolean));
      return trees.get(c);
    },
    read(c, p) {
      const k = `${c}:${p}`;
      if (!texts.has(k)) texts.set(k, toLF(git('show', k)));
      return texts.get(k);
    },
    changed() { return git('diff', '--name-only', '-z', BASE, SPLIT).split('\0').filter(Boolean); },
  };
}

const firstDiff = (a, b) => {
  const A = a.split('\n');
  const B = b.split('\n');
  for (let i = 0; i < Math.max(A.length, B.length); i++) {
    if (A[i] !== B[i]) return `строка ${i + 1}: было «${(A[i] ?? '<нет>').slice(0, 90)}», стало «${(B[i] ?? '<нет>').slice(0, 90)}»`;
  }
  return 'различий нет';
};

export function runSplitCheck(rd = gitReader()) {
  const results = [];
  const rule = (id, title, fn) => {
    const fails = [];
    const notes = [];
    try { fn((m) => fails.push(m), (m) => notes.push(m)); } catch (e) { fails.push('правило не выполнилось: ' + e.message); }
    results.push({ id, title, fails, notes });
  };
  const tree = new Set(rd.tree(SPLIT));
  const setAt = [...tree].filter((f) => f.startsWith(DIR) && f.endsWith('.md') && !f.slice(DIR.length).includes('/')).sort();
  const part = (p) => rd.read(SPLIT, p);
  const orig = (p) => rd.read(BASE, p);

  rule('S', 'состав набора после деления: ровно объявленные файлы', (fail, note) => {
    const want = expectedFiles();
    for (const f of want) if (!tree.has(f)) fail(`нет файла ${f}`);
    for (const f of setAt) if (!want.includes(f)) fail(`лишний файл ${f}`);
    note(`в наборе ${setAt.length} файлов, объявлено ${want.length}`);
  });

  rule('N1', `каждый файл набора не длиннее ${LIMIT} знаков`, (fail, note) => {
    let max = ['', 0];
    for (const f of setAt) {
      const n = sizeOf(part(f));
      if (n > max[1]) max = [f, n];
      if (n > LIMIT) fail(`${f}: ${n} знаков`);
    }
    note(`самый длинный: ${max[0]}, ${max[1]} знаков`);
  });

  rule('N2', 'части по объявленному порядку разделов равны исходному тексту (кроме строк-заголовков и адресов ссылок)', (fail, note) => {
    for (const fam of families) {
      const origSegs = cut(orig(fam.orig), fam.segments);
      const bodies = new Map();
      let ok = true;
      for (const p of partsOf(fam)) {
        if (!tree.has(p)) { fail(`${fam.orig}: нет части ${p}`); ok = false; continue; }
        const s = stripHeader(part(p));
        if (!s.ok) { fail(`${p}: ${s.why}`); ok = false; continue; }
        try { bodies.set(p, cut(s.body, fam.segments.filter((x) => x.part === p))); } catch (e) { fail(`${p}: ${e.message}`); ok = false; }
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
      const text = orig(fam.orig);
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

  rule('N4', 'ссылки ведут к существующим файлам и якорям; явные якоря четырёх файлов на месте', (fail, note) => {
    const docs = new Map([...tree].filter(isDoc).map((f) => [f, part(f)]));
    checkLinks(makeSnap(docs, tree), fail, note);
    for (const fam of families) {
      const want = explicitIds(orig(fam.orig));
      const got = partsOf(fam).filter((p) => tree.has(p)).flatMap((p) => explicitIds(part(p)));
      for (const id of want) {
        const k = got.filter((x) => x === id).length;
        if (k !== 1) fail(`${fam.orig}: якорь ${id} встречается в частях ${k} раз`);
      }
      for (const id of got) if (!want.includes(id)) fail(`${fam.orig}: в частях появился новый якорь ${id}`);
    }
  });

  rule('N5', 'коммит деления изменил только документы; аудиты не изменены', (fail, note) => {
    const changed = rd.changed();
    for (const f of changed) {
      if (f.startsWith('docs/audit/')) fail(`изменён аудит ${f}`);
      else if (!/\.md$/i.test(f)) fail(`изменён не документ: ${f}`);
    }
    note(`файлов изменено между двумя коммитами: ${changed.length}`);
  });

  rule('X', 'остальные документы отличаются от исходных только адресами ссылок', (fail, note) => {
    const partFiles = families.flatMap(partsOf);
    let same = 0;
    for (const f of rd.tree(BASE).filter((x) => /\.md$/i.test(x))) {
      if (families.some((x) => x.orig === f) || partFiles.includes(f)) continue;
      if (!tree.has(f)) { fail(`пропал документ ${f}`); continue; }
      const a = canon(orig(f), f);
      const b = canon(part(f), f);
      if (a === b) { same++; continue; }
      const B = new Set(b.split('\n'));
      const gone = a.split('\n').filter((x) => !B.has(x)).length;
      if (handEdited.includes(f)) note(`${f}: объявленная правка руками, изменённых строк исходного текста: ${gone}`);
      else fail(`${f}: ${firstDiff(a, b)}`);
    }
    note(`без отличий, кроме адресов: ${same} документов`);
  });

  return results;
}

// Проверка самого доказательства: порча текста коммита деления в памяти обязана уронить ровно названные правила.
export function selftestSplit(rd = gitReader()) {
  const cases = [
    ['в части изменено одно слово', DIR + 'SPEC-011-R3.md', (t) => t.replace('file_stat', 'file_stats'), ['N2']],
    ['из части пропал абзац', DIR + 'BASELINE-010.md', (t) => t.replace(/\n### FR-2 [^\n]*\n/, '\n'), ['N2']],
    ['ссылка ведёт в часть, где этого якоря нет', DIR + 'LOG-011-R3a.md', (t) => t.replace('SPEC-011-R3.md#r3a-handles', 'SPEC-011-rust-core-parity.md#r3a-handles'), ['N4']],
    ['якорь переименован', DIR + 'SPEC-011-differences.md', (t) => t.replace('<a id="boundaries"></a>', '<a id="limits"></a>'), ['N2', 'N4']],
    ['файл длиннее предела', DIR + 'ROADMAP.md', (t) => t + '\n' + 'x'.repeat(6000) + '\n', ['N1', 'X']],
    ['в неделёном документе изменён текст', DIR + 'SPEC-021-agent-swarm.md', (t) => t.replace('Рой агентов', 'Рой агента'), ['X']],
  ];
  const lines = [];
  let bad = 0;
  for (const [name, file, fn, expect] of cases) {
    let changed = false;
    const spoiled = {
      ...rd,
      read(c, p) {
        const t = rd.read(c, p);
        if (c !== SPLIT || p !== file) return t;
        const m = fn(t);
        changed = m !== t;
        return m;
      },
    };
    const failed = runSplitCheck(spoiled).filter((r) => r.fails.length).map((r) => r.id).sort();
    const ok = changed && failed.join() === [...expect].sort().join();
    if (!ok) bad++;
    lines.push(`${ok ? 'OK  ' : 'BAD '} порча: ${name}: упали ${failed.join(', ') || 'никакие'}${ok ? '' : `; ожидалось ${expect.join(', ')}${changed ? '' : '; пример не изменил текст'}`}`);
  }
  return { lines, bad, total: cases.length };
}
