// Доказательства по истории этапа 0: факты, которых не видно по файлам одного коммита.
// Читаются только объекты git закреплённых коммитов. Проверки записаны здесь целиком и не зависят от rules.mjs:
// будущие правки правил набора эти доказательства не меняют. В мелкой копии (fetch-depth 1) пункт честно пропускается.
import { git, toLF, DIR } from './lib.mjs';

export const PINS = {
  pre: 'c0300c0d71ca03cad0d2be6a5d0a2bafd8e246c4', // до сведения набора
  a: '59b20dae6d00dff83726cff8a71d4abaf9a89aea', // перед шагом 0.2
  b: '4342509450f3f520584bb74e6186269a7faeff0b', // шаг 0.2
  c: '3e70852fb45bf37dc4be2bcab6c22e50b002c15a', // перед шагом 0.4
  d: 'c9e471837dbdbfc3ef976724141b1df79235fa37', // шаг 0.4
};
const short = (c) => c.slice(0, 7);

export function historyReader() {
  const texts = new Map();
  const trees = new Map();
  return {
    available() {
      try { for (const c of Object.values(PINS)) git('cat-file', '-e', `${c}^{commit}`); return true; } catch { return false; }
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
    changed(a, b, ...paths) {
      return git('diff', '--name-only', '-z', a, b, '--', ...(paths.length ? paths : ['.'])).split('\0').filter(Boolean);
    },
  };
}

const PLAN = DIR + 'PLAN.md';
const README = DIR + 'README.md';
const ROADMAP = DIR + 'ROADMAP.md';
const DECISIONS = DIR + 'DECISIONS.md';
const SPEC000 = DIR + 'SPEC-000-spec-set.md';
const WORDS = ['не начат', 'следующий', 'в работе', 'сделан, ждёт приёмки', 'принят'];
const setOf = (rd, c) => rd.tree(c).filter((f) => f.startsWith(DIR) && f.endsWith('.md') && !f.slice(DIR.length).includes('/')).sort();
const cells = (l) => l.trim().replace(/^\|/, '').replace(/\|$/, '').split('|').map((s) => s.trim());
const hasHeading = (text, h) => text.split('\n').includes(h);
const ID = /(?<![\p{L}\p{N}_\-/.#])(?:FR|NFR|AC|T|R|B|F|G|H|S|M|N|K)-?\d+(?:\.\d+)*[a-z]?(?![\p{L}\p{N}_])/gu;
const RUN = /actions\/runs\/(\d+)/g;
const SHA = /`[0-9a-f]{7,40}`/g;

// Номера по разделам: файл и ближайший якорь выше по тексту.
function sectionIds(rd, c) {
  const map = new Map();
  for (const f of setOf(rd, c)) {
    let anchor = '';
    for (const line of rd.read(c, f).split('\n')) {
      const a = /^<a id="([^"]+)"><\/a>\s*$/.exec(line);
      if (a) { anchor = a[1]; continue; }
      for (const m of line.matchAll(ID)) {
        const k = `${f.slice(DIR.length)}#${anchor}`;
        if (!map.has(k)) map.set(k, new Set());
        map.get(k).add(m[0]);
      }
    }
  }
  return map;
}
const tokens = (rd, c, re) => new Set(setOf(rd, c).flatMap((f) => [...rd.read(c, f).matchAll(re)].map((m) => m[0])));

// Правила сверки из закреплённого коммита, загруженные в память: на диск ничего не пишется.
// В тексте меняются ровно два места, оба вне правил: откуда rules.mjs берёт lib.mjs и как lib.mjs узнаёт свою папку.
const once = (text, find, to, where) => {
  if (text.split(find).length !== 2) throw new Error(`${where}: ожидалось одно место «${find}»`);
  return text.replace(find, () => to);
};
const dataUrl = (src) => 'data:text/javascript;base64,' + Buffer.from(src, 'utf8').toString('base64');
async function pinnedCheck(rd, commit) {
  const lib = dataUrl(once(rd.read(commit, 'scripts/spec-check/lib.mjs'), 'fileURLToPath(import.meta.url)', 'process.cwd()', 'lib.mjs'));
  const rules = dataUrl(once(rd.read(commit, 'scripts/spec-check/rules.mjs'), "from './lib.mjs'", `from '${lib}'`, 'rules.mjs'));
  const [r, l] = await Promise.all([import(rules), import(lib)]);
  return { runRules: r.runRules, growRegistry: r.growRegistry, makeSnap: l.makeSnap };
}

const PROOFS = [
  ['HM3', 'M3', `шаг 0.2 (${short(PINS.b)}): состояние, порядок работ и долги есть только в PLAN; README, ROADMAP и AGENTS ведут в PLAN`, (rd, fail, note) => {
    const { a, b } = PINS;
    let files = 0;
    for (const f of setOf(rd, b)) {
      if (f === PLAN) continue;
      files++;
      rd.read(b, f).split('\n').forEach((l, i) => {
        if (/^\s*[-*+] \[[ xX]\] /.test(l)) fail(`${f}:${i + 1}: флажок задачи вне PLAN`);
        if (l.startsWith('|') && cells(l).some((c) => /^\**(Состояние|Статус)\**$/.test(c))) fail(`${f}:${i + 1}: колонка состояния вне PLAN`);
        if (/^\**(Статус|Состояние)\**[^:\n]{0,80}:/.test(l) && !l.includes('](PLAN.md')) fail(`${f}:${i + 1}: строка состояния вне PLAN`);
      });
    }
    for (const [file, h] of [[README, '## Состояние'], [ROADMAP, '## Порядок работ'], [ROADMAP, '## Долги и уборка']]) {
      if (!hasHeading(rd.read(a, file), h)) fail(`до шага в ${file} не было раздела «${h}»: сравнивать не с чем`);
      if (hasHeading(rd.read(b, file), h)) fail(`после шага в ${file} остался раздел «${h}»`);
    }
    for (const h of ['## Шаги по порядку', '## Состояние спек', '## Долги и уборка']) if (!hasHeading(rd.read(b, PLAN), h)) fail(`в PLAN нет раздела «${h}»`);
    for (const f of [README, ROADMAP]) if (!rd.read(b, f).includes('](PLAN.md')) fail(`${f} не ссылается на PLAN`);
    if (!rd.read(b, 'AGENTS.md').includes('docs/spec/PLAN.md')) fail('AGENTS.md не называет docs/spec/PLAN.md');
    note(`файлов набора без состояния: ${files}; из README ушёл раздел «Состояние», из ROADMAP ушли «Порядок работ» и «Долги и уборка», в PLAN они есть`);
  }],
  ['HM4', 'M4', `шаг 0.2 (${short(PINS.a)} → ${short(PINS.b)}): номера, ссылки на CI, номера коммитов, решения и строки таблиц состояния не потеряны`, (rd, fail, note) => {
    const { a, b } = PINS;
    const before = sectionIds(rd, a);
    const after = sectionIds(rd, b);
    // Шаг 0.2 переносил состояние и порядок работ из README и ROADMAP в PLAN: номер из этих двух файлов
    // обязан остаться в своём разделе или стоять в PLAN. Во всех остальных файлах он обязан остаться в своём разделе.
    const inPlan = new Set([...rd.read(b, PLAN).matchAll(ID)].map((m) => m[0]));
    let ids = 0;
    let movedIds = 0;
    for (const [k, set] of before) {
      const movable = k.startsWith('README.md#') || k.startsWith('ROADMAP.md#');
      for (const t of set) {
        ids++;
        if (after.get(k)?.has(t)) continue;
        if (movable && inPlan.has(t)) movedIds++;
        else fail(`пропал номер ${t} (раздел ${k})`);
      }
    }
    const lost = (re) => { const B = tokens(rd, b, re); const A = tokens(rd, a, re); for (const t of A) if (!B.has(t)) fail(`пропало из набора: ${t}`); return A.size; };
    const runs = lost(RUN);
    const shas = lost(SHA);
    const rows = (c) => rd.read(c, DECISIONS).split('\n').filter((l) => /^\| *(\d+|O\d+) *\|/.test(l)).map((l) => cells(l).slice(0, 2).join(' | '));
    const kept = new Set(rows(b));
    const decisions = rows(a);
    for (const r of decisions) if (!kept.has(r)) fail(`решение изменено или пропало: ${r.slice(0, 70)}`);
    const planKeys = rd.read(b, PLAN).split('\n').filter((l) => l.startsWith('|')).map((l) => cells(l)[0]);
    const keys = rd.read(a, README).split('\n').filter((l) => l.startsWith('|')).map((l) => cells(l)[0]).filter((k) => /^\d{3}$/.test(k) || /^R\d/.test(k));
    for (const k of keys) {
      const found = /^\d{3}$/.test(k) ? planKeys.includes(k) : planKeys.some((p) => p === k || new RegExp(`(^|[^\\p{L}\\p{N}])${k}$`, 'u').test(p));
      if (!found) fail(`строки «${k}» из таблиц состояния прежнего README нет в PLAN`);
    }
    note(`номеров по разделам: ${ids}, из них переехало из README и ROADMAP в PLAN: ${movedIds}; запусков CI: ${runs}; номеров коммитов: ${shas}; решений: ${decisions.length}; строк состояния спек и шагов: ${keys.length}. Перенос остального текста читает Тестер по файлам двух коммитов`);
  }],
  ['HM5', 'M5', `шаг 0.2 (${short(PINS.pre)} → ${short(PINS.b)}): аудиты не изменены, их ссылки на набор ведут к файлам`, (rd, fail, note) => {
    const { pre, b } = PINS;
    for (const f of rd.changed(pre, b, 'docs/audit')) fail(`изменён аудит ${f}`);
    const tree = new Set(rd.tree(b));
    let n = 0;
    let swarm = false;
    for (const f of rd.tree(b).filter((x) => x.startsWith('docs/audit/') && x.endsWith('.md'))) {
      for (const m of rd.read(b, f).matchAll(/\]\(\.\.\/spec\/([^)#\s]+)/g)) {
        n++;
        if (m[1] === 'SPEC-021-agent-swarm.md') swarm = true;
        if (!tree.has(DIR + m[1])) fail(`${f}: ссылка на ${m[1]}, а такого файла в наборе нет`);
      }
    }
    if (!swarm) fail('в аудитах нет ссылки на SPEC-021-agent-swarm.md');
    note(`ссылок из аудитов в набор: ${n}`);
  }],
  ['HM7', 'M7', `шаг 0.2 (${short(PINS.a)} → ${short(PINS.b)}): изменены только документы`, (rd, fail, note) => {
    const changed = rd.changed(PINS.a, PINS.b);
    for (const f of changed) if (!/\.md$/i.test(f)) fail(`изменён не документ: ${f}`);
    if (!changed.length) fail('между коммитами нет изменений');
    note(`изменено файлов: ${changed.length}`);
  }],
  ['HK7', 'K7', `сверка шага 0.4 (правила из ${short(PINS.d)}) падает на наборе перед шагом (${short(PINS.c)}) по нужной причине; реестра тогда не было`, async (rd, fail, note) => {
    const { c } = PINS;
    if (rd.tree(c).includes('scripts/spec-check/registry.json')) fail('реестр уже был в репозитории');
    const plan = rd.read(c, PLAN);
    const rows = plan.split('\n').filter((l) => /^\| (\d\.\d|П\.\d|R\d)/.test(l)).map(cells).filter((r) => r.length >= 5);
    const bad = rows.filter((r) => !WORDS.some((w) => r[r.length - 1].startsWith(w)));
    if (!(bad.length === 1 && bad[0][0] === '0.3' && bad[0][bad[0].length - 1].startsWith('отправлен'))) fail(`ожидалась одна строка с состоянием вне разрешённых слов, шаг 0.3 «отправлен»; найдено: ${bad.map((r) => r[0]).join(', ') || 'ничего'}`);
    const now = /^- \*\*В работе:\*\* шаг (\d\.\d)/m.exec(plan);
    const working = rows.filter((r) => r[r.length - 1].startsWith('в работе')).map((r) => r[0]);
    if (!(now && now[1] === '0.3' && working.length === 0)) fail(`ожидалось: «Сейчас» называет в работе шаг 0.3, а в таблицах в работе нет ни одного; найдено: «Сейчас» ${now?.[1] ?? 'ничего'}, в таблицах ${working.join(', ') || 'ничего'}`);
    note(`строк шагов: ${rows.length}; шаг 0.3 записан словом «отправлен»; «Сейчас» называл в работе шаг 0.3, в таблицах в работе не было ни одного`);
    // Сама сверка шага 0.4: её правила берутся из коммита шага и запускаются в памяти на наборе до шага.
    const old = await pinnedCheck(rd, PINS.d);
    const tree = rd.tree(c);
    const md = new Map(tree.filter((p) => /\.md$/i.test(p) && !/(^|\/)node_modules\//.test(p)).map((p) => [p, rd.read(c, p)]));
    const snap = old.makeSnap(md, new Set(tree));
    const failed = (reg) => old.runRules(snap, reg).filter((r) => r.fails.length);
    const bare = failed(null).map((r) => r.id).sort().join(', ');
    if (bare !== 'CI, IDS, STEPS') fail(`без реестра сверка шага 0.4 должна упасть на CI, IDS и STEPS; упала на: ${bare || 'ни на чём'}`);
    const withReg = failed(old.growRegistry(snap, null));
    const steps = withReg.length === 1 && withReg[0].id === 'STEPS' ? withReg[0].fails : null;
    if (!steps) fail(`с реестром, собранным из того же набора, сверка шага 0.4 должна упасть только на STEPS; упала на: ${withReg.map((r) => r.id).join(', ') || 'ни на чём'}`);
    else {
      if (!steps.some((m) => m.includes('шаг 0.3') && m.includes('отправлен'))) fail('среди ошибок STEPS нет ошибки о состоянии шага 0.3');
      if (!steps.some((m) => m.includes('«Сейчас»'))) fail('среди ошибок STEPS нет ошибки о разделе «Сейчас»');
      note(`правила из ${short(PINS.d)} на наборе ${short(c)}: без реестра упали ${bare}; с реестром только STEPS, ошибок ${steps.length}: ${steps.map((m) => m.slice(0, 60)).join(' / ')}`);
    }
  }],
  ['HK8', 'K8', `шаг 0.4 (${short(PINS.c)} → ${short(PINS.d)}): изменены только разрешённые файлы; критерии шагов 0.2 и 0.3 перенесены дословно`, (rd, fail, note) => {
    const { c, d } = PINS;
    const allowed = /^(scripts\/spec-check\/[^/]+|\.github\/workflows\/spec-check\.yml|AGENTS\.md|docs\/spec\/(PLAN|README|DECISIONS|SPEC-000-spec-set)\.md)$/;
    const changed = rd.changed(c, d);
    for (const f of changed) if (!allowed.test(f)) fail(`изменён файл вне разрешённых: ${f}`);
    const old = rd.read(c, PLAN).split('\n');
    const from = old.findIndex((l) => l.startsWith('### Шаг 0.2'));
    const to = old.indexOf('<a id="debts"></a>');
    if (from < 0 || to < from) { fail('в прежнем PLAN не найдены задачи шагов 0.2 и 0.3'); return; }
    const spec = new Set(rd.read(d, SPEC000).split('\n'));
    const plan = new Set(rd.read(d, PLAN).split('\n'));
    let moved = 0;
    let kept = 0;
    for (const l of old.slice(from, to)) {
      if (!l.trim() || l.startsWith('### ') || l === 'Задачи:') continue;
      if (l.startsWith('- [')) { if (plan.has(l)) kept++; else fail(`строка задачи пропала из PLAN: ${l.slice(0, 70)}`); }
      else if (spec.has(l)) moved++;
      else fail(`строка не перенесена в SPEC-000 дословно: ${l.slice(0, 70)}`);
    }
    note(`изменено файлов: ${changed.length}; строк перенесено в SPEC-000 дословно: ${moved}; строк задач осталось в PLAN: ${kept}`);
  }],
];

export async function runHistory(rd = historyReader()) {
  const results = [];
  for (const [id, criterion, title, fn] of PROOFS) {
    const fails = [];
    const notes = [];
    try { await fn(rd, (m) => fails.push(m), (m) => notes.push(m)); } catch (e) { fails.push('доказательство не выполнилось: ' + e.message); }
    results.push({ id, title: `${title} (критерий ${criterion})`, fails, notes });
  }
  return results;
}

// Проверка самих доказательств: порча в памяти обязана уронить ровно названное доказательство.
export async function selftestHistory(rd = historyReader()) {
  const { pre, a, b, c, d } = PINS;
  const text = (commit, file, fn) => ({ read: (cc, p) => { const t = rd.read(cc, p); return cc === commit && p === file ? fn(t) : t; } });
  const diff = (x, y, extra, only) => ({ changed: (p, q, ...paths) => { const list = rd.changed(p, q, ...paths); return p === x && q === y && (!only || paths.includes(only)) ? [...list, extra] : list; } });
  const cases = [
    ['после шага 0.2 в README остался флажок задачи', text(b, README, (t) => t + '\n- [ ] проверить\n'), 'HM3'],
    ['после шага 0.2 в ROADMAP остался раздел «Порядок работ»', text(b, ROADMAP, (t) => t + '\n## Порядок работ\n'), 'HM3'],
    ['шаг 0.2 потерял решение владельца', text(b, DECISIONS, (t) => t.replace(/\n\| 5 \|[^\n]*/, '')), 'HM4'],
    ['шаг 0.2 потерял критерий G8', text(b, DIR + 'LOG-011.md', (t) => t.replaceAll('G8', 'критерий')), 'HM4'],
    ['шаг 0.2 изменил аудит', diff(pre, b, 'docs/audit/2026-11-28-zeroide-parity.md', 'docs/audit'), 'HM5'],
    ['шаг 0.2 изменил код', diff(a, b, 'src/index.ts'), 'HM7'],
    ['перед шагом 0.4 раздел «Сейчас» сходился с таблицей', text(c, PLAN, (t) => t.replace(/^- \*\*В работе:\*\* шаг 0\.3/m, '- **В работе:** ничего; раньше шаг 0.3')), 'HK7'],
    ['сверка шага 0.4 не замечает ошибок в шагах прежнего набора', text(d, 'scripts/spec-check/rules.mjs', (t) => t.replace('function checkSteps(snap, fail, note) {', 'function checkSteps(snap, fail, note) { return;')), 'HK7'],
    ['шаг 0.4 изменил код сервера', diff(c, d, 'src/index.ts'), 'HK8'],
    ['критерий M3 перенесён с правкой', text(d, SPEC000, (t) => t.replace('- M3. В README нет таблиц состояния', '- M3. В README нет таблиц')), 'HK8'],
  ];
  const lines = [];
  let bad = 0;
  const base = (await runHistory(rd)).filter((r) => r.fails.length).length;
  for (const [name, patch, expect] of cases) {
    const failed = (await runHistory({ ...rd, ...patch })).filter((r) => r.fails.length).map((r) => r.id);
    const ok = base === 0 && failed.join() === expect;
    if (!ok) bad++;
    lines.push(`${ok ? 'OK  ' : 'BAD '} порча: ${name}: упали ${failed.join(', ') || 'никакие'}${ok ? '' : `; ожидалось ${expect}`}`);
  }
  return { lines, bad, total: cases.length };
}
