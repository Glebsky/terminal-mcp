// Проверка самой сверки. Набор портится в памяти, диск не меняется.
// Испорченный пример обязан уронить ровно названные правила; законная правка обязана пройти все.
import { DIR, REPO_SLUG, cloneSnap } from './lib.mjs';
import { runRules, growRegistry, stepRows, STATES, judgeRun, ciClaims } from './rules.mjs';

const f = (name) => DIR + name;
const PLAN = f('PLAN.md');
const README = f('README.md');
const RUN = `https://github.com/${REPO_SLUG}/actions/runs/`;

function edit(s, file, fn) {
  const before = s.md.get(file);
  if (before === undefined) throw new Error(`нет файла ${file}`);
  const after = fn(before);
  if (after === before) throw new Error(`пример не изменил ${file}`);
  s.md.set(file, after);
}
const append = (s, file, text) => edit(s, file, (t) => t + text);
const add = (s, file, text) => { s.md.set(file, text); s.paths.add(file); };
const drop = (s, file) => { if (!s.md.delete(file)) throw new Error(`нет файла ${file}`); s.paths.delete(file); };
const mapLines = (t, test, fn) => t.split('\n').map((l) => (test(l) ? fn(l) : l)).join('\n');
const lastCell = (l, value) => l.replace(/\|[^|]*\|\s*$/, `| ${value} |`);
const isRow = (id) => (l) => l.startsWith(`| ${id} `);
const stateOf = (r) => STATES.find((w) => r.state.startsWith(w));
function swapRows(t, x, y) {
  const lines = t.split('\n');
  const a = lines.findIndex(isRow(x));
  const b = lines.findIndex(isRow(y));
  if (a < 0 || b < 0) throw new Error(`нет строк шагов ${x} и ${y}`);
  [lines[a], lines[b]] = [lines[b], lines[a]];
  return lines.join('\n');
}

// Раздел «Сейчас» переписывается по таблице шагов: так выглядит честный переход шага в новое состояние.
function syncNow(plan) {
  const rows = stepRows(plan).filter((r) => r.id !== null);
  const say = (word) => { const ids = rows.filter((r) => stateOf(r) === word).map((r) => r.id); return ids.length ? `шаг ${ids.join(', ')}.` : 'ничего.'; };
  return plan.replace(/^- \*\*В работе:\*\*.*$/m, `- **В работе:** ${say('в работе')}`).replace(/^- \*\*Следующий:\*\*.*$/m, `- **Следующий:** ${say('следующий')}`);
}

const SPOILED = [
  ['в набор добавлен файл, которого нет в карте README', ['SET'], (s) => add(s, f('SPEC-099-extra.md'), '# SPEC-099 · Лишний файл\n')],
  ['из набора пропал файл, на который ведут ссылки', ['LINKS', 'SET'], (s) => drop(s, f('SPEC-016-tools-parity.md'))],
  ['в папке набора лежит не документ', ['SET'], (s) => s.paths.add(f('notes.txt'))],
  ['файл длиннее предела', ['LEN'], (s) => append(s, f('ROADMAP.md'), '\n' + 'x'.repeat(6000) + '\n')],
  ['ссылка на якорь, которого нет', ['LINKS'], (s) => edit(s, f('LOG-011-R3a.md'), (t) => t.replace('SPEC-011-R3.md#r3a-handles', 'SPEC-011-R3.md#r3a-none'))],
  ['ссылка на файл, которого нет', ['LINKS'], (s) => edit(s, README, (t) => t.replace('(PLAN.md#now)', '(PLAN-2.md#now)'))],
  ['якорь объявлен дважды', ['LINKS'], (s) => append(s, f('LOG-011.md'), '\n<a id="summary"></a>\n')],
  ['пропала строка с критерием AC3', ['IDS'], (s) => edit(s, f('BASELINE-001-004.md'), (t) => t.replace(/\n- AC3\. [^\n]*/, ''))],
  ['добавлен критерий, не записанный в реестр', ['IDS'], (s) => edit(s, f('BASELINE-001-004.md'), (t) => t.replace(/(\n- AC4\. [^\n]*)/, '$1\n- AC9. Новый критерий.'))],
  ['якорь раздела переименован', ['IDS', 'LINKS'], (s) => edit(s, f('BASELINE-005-006.md'), (t) => t.replace('<a id="spec-006"></a>', '<a id="spec-six"></a>'))],
  ['ссылка на запуск ведёт в другой репозиторий', ['CI'], (s) => edit(s, f('BASELINE-010.md'), (t) => t.replace(RUN, RUN.replace(REPO_SLUG, 'Glebsky/other')))],
  ['ссылка на запуск пропала из набора', ['CI'], (s) => {
    const run = new RegExp(RUN.replace(/[.\/]/g, '\\$&') + '(\\d+)').exec(s.md.get(PLAN))?.[1];
    if (!run) throw new Error('в PLAN нет ссылки на запуск');
    for (const file of [...s.md.keys()]) if (file.startsWith(DIR) && s.md.get(file).includes(RUN + run)) edit(s, file, (t) => t.replaceAll(RUN + run, 'https://example.com/'));
  }],
  ['в строке со ссылкой на запуск не назван коммит', ['CI'], (s, reg) => append(s, f('ROADMAP.md'), `\nПроверено: [запуск](${RUN}${reg.runs[0]}).\n`)],
  ['состояние шага вне разрешённых слов', ['STEPS'], (s) => edit(s, PLAN, (t) => t.replace('| не начат |', '| готово |'))],
  ['строки шагов 0.3 и 0.4 переставлены', ['STEPS'], (s) => edit(s, PLAN, (t) => {
    const lines = t.split('\n');
    const a = lines.findIndex(isRow('0.3'));
    const b = lines.findIndex(isRow('0.4'));
    if (a < 0 || b < 0) throw new Error('нет строк шагов 0.3 и 0.4');
    [lines[a], lines[b]] = [lines[b], lines[a]];
    return lines.join('\n');
  })],
  ['раздел «Сейчас» называет в работе другой шаг', ['STEPS'], (s) => edit(s, PLAN, (t) => t.replace(/^- \*\*В работе:\*\*.*$/m, '- **В работе:** шаг 1.8.'))],
  ['шаг зависит от шага, который стоит ниже', ['STEPS'], (s) => edit(s, PLAN, (t) => mapLines(t, isRow('1.1'), (l) => l.replace('| этап 0 |', '| 1.4 |')))],
  ['флажок задачи вне PLAN', ['STATE'], (s) => append(s, README, '\n- [ ] проверить набор\n')],
  ['колонка «Состояние» вне PLAN', ['STATE'], (s) => append(s, f('ROADMAP.md'), '\n| Спека | Состояние |\n|---|---|\n| 012 | не начата |\n')],
  ['строка «Статус» вне PLAN', ['STATE'], (s) => append(s, f('SPEC-021-agent-swarm.md'), '\nСтатус: в работе\n')],
  ['документ во вложенной папке набора', ['SET'], (s) => add(s, f('parts/SPEC-098-nested.md'), '# SPEC-098 · Вложенный файл\n')],
  ['ссылка-сноска на файл, которого нет', ['LINKS'], (s) => append(s, f('ROADMAP.md'), '\n[план]: PLAN-2.md\n')],
  ['адрес в href на файл, которого нет', ['LINKS'], (s) => append(s, f('ROADMAP.md'), '\n<a href="PLAN-2.md">план</a>\n')],
  ['строки шагов R1 и R2a переставлены', ['STEPS'], (s) => edit(s, PLAN, (t) => swapRows(t, 'R1', 'R2a'))],
  ['шаг с буквой R зависит от шага, который стоит ниже', ['STEPS'], (s) => edit(s, PLAN, (t) => mapLines(t, isRow('R2a'), (l) => l.replace('| R1 |', '| R3b |')))],
];

const LEGIT = [
  ['добавлена новая спека и строка в карте README', (s) => {
    add(s, f('SPEC-022-example.md'), '# SPEC-022 · Пример\n\nСостояние: [PLAN](PLAN.md#specs).\n');
    edit(s, README, (t) => t.replace(/(\n\| \[SPEC-021-agent-swarm\.md\][^\n]*)/, '$1\n| [SPEC-022-example.md](SPEC-022-example.md) | Пример | перед началом 022 |'));
  }],
  ['в тексте части исправлена опечатка', (s) => edit(s, f('SPEC-011-R3.md'), (t) => t.replace('Каталог:', 'Каталог инструментов:'))],
  ['добавлен новый критерий и записан в реестр', (s, reg) => {
    edit(s, f('BASELINE-001-004.md'), (t) => t.replace(/(\n- AC4\. [^\n]*)/, '$1\n- AC9. Новый критерий.'));
    return growRegistry(s, reg);
  }],
  ['шаг перешёл в следующее состояние, раздел «Сейчас» обновлён', (s) => edit(s, PLAN, (t) => {
    const rows = stepRows(t).filter((r) => r.id !== null);
    const cur = rows.find((r) => stateOf(r) === 'в работе');
    const next = rows.find((r) => stateOf(r) === 'следующий') ?? rows.find((r) => stateOf(r) === 'не начат');
    if (!next) throw new Error('в PLAN нет шага, который можно начать');
    let out = t;
    if (cur) out = mapLines(out, isRow(cur.id), (l) => lastCell(l, 'сделан, ждёт приёмки'));
    out = mapLines(out, isRow(next.id), (l) => lastCell(l, 'в работе'));
    return syncNow(out);
  })],
  ['ссылка с подписью и ссылка на заголовок с кодированным адресом', (s) => append(s, f('ROADMAP.md'), '\nСм. [план](PLAN.md#now "Сейчас") и [шаги](PLAN.md#%D1%88%D0%B0%D0%B3%D0%B8-%D0%BF%D0%BE-%D0%BF%D0%BE%D1%80%D1%8F%D0%B4%D0%BA%D1%83).\n')],
  ['добавлена ссылка на новый запуск CI и записана в реестр', (s, reg) => {
    append(s, PLAN, `\nПроверка: \`abcdef1\`, [CI](${RUN}1).\n`);
    return growRegistry(s, reg);
  }],
  ['слова «состояние» и «в работе» в обычном тексте вне PLAN', (s) => append(s, f('ROADMAP.md'), '\nСостояние дел записано в плане, а эта спека сейчас в работе.\n')],
  ['флажок внутри блока кода вне PLAN', (s) => append(s, README, '\n```\n- [ ] пример флажка в блоке кода\n```\n')],
  ['ссылка-сноска и адрес в href на существующий файл; href в коде как пример', (s) => append(s, f('ROADMAP.md'), '\n[план]: PLAN.md#now\n\n<a href="PLAN.md">план</a>, а `href="NOPE.md"` здесь только пример.\n\n```\n<a href="NOPE.md">пример в блоке кода</a>\n```\n')],
];

const claim = (red) => ({ shas: ['abc1234'], red });
const ghRun = (conclusion, sha = 'abc1234def0', status = 'completed') => ({ sha, status, conclusion });
const JUDGE = [
  ['зелёная ссылка, запуск прошёл', claim(false), ghRun('success'), 'ok'],
  ['зелёная ссылка, запуск не прошёл', claim(false), ghRun('failure'), 'fail'],
  ['красная ссылка, запуск не прошёл', claim(true), ghRun('failure'), 'ok'],
  ['красная ссылка, а запуск прошёл', claim(true), ghRun('success'), 'fail'],
  ['запуск шёл на другом коммите', claim(false), ghRun('success', 'fff0000aaa1'), 'fail'],
  ['запуск ещё идёт', claim(false), ghRun(null, 'abc1234def0', 'in_progress'), 'fail'],
  ['запуска нет на GitHub', claim(false), { missing: true }, 'fail'],
  ['GitHub не ответил', claim(false), { blocked: 'HTTP 403' }, 'blocked'],
];

export function runSelftest(snap, reg) {
  const lines = [];
  let bad = 0;
  const failed = (s, r) => runRules(s, r).filter((x) => x.fails.length).map((x) => x.id).sort();
  for (const [name, expect, fn] of SPOILED) {
    let got;
    try {
      const s = cloneSnap(snap);
      fn(s, reg);
      got = failed(s, reg);
    } catch (e) { got = ['ОШИБКА ПРИМЕРА: ' + e.message]; }
    const ok = got.join() === [...expect].sort().join();
    if (!ok) bad++;
    lines.push(`${ok ? 'OK  ' : 'BAD '} порча: ${name}: упали ${got.join(', ') || 'никакие'}${ok ? '' : `; ожидалось ${expect.join(', ')}`}`);
  }
  for (const [name, fn] of LEGIT) {
    let got;
    try {
      const s = cloneSnap(snap);
      const r = fn(s, reg) ?? reg;
      got = failed(s, r);
    } catch (e) { got = ['ОШИБКА ПРИМЕРА: ' + e.message]; }
    const ok = got.length === 0;
    if (!ok) bad++;
    lines.push(`${ok ? 'OK  ' : 'BAD '} законная правка: ${name}: ${ok ? 'все правила прошли' : 'упали ' + got.join(', ')}`);
  }
  const words = { ok: 'принят', fail: 'отклонён', blocked: 'не проверен' };
  for (const [name, c, x, expect] of JUDGE) {
    const j = judgeRun(c, x);
    const got = j.blocked ? 'blocked' : j.fails.length ? 'fail' : 'ok';
    if (got !== expect) bad++;
    lines.push(`${got === expect ? 'OK  ' : 'BAD '} решение по запуску: ${name}: ${words[got]}${got === expect ? '' : `; ожидалось: ${words[expect]}`}`);
  }
  // Красным запуск называет только текст самой ссылки, а не слова рядом.
  let marks = 'ОШИБКА ПРИМЕРА';
  try {
    const s = cloneSnap(snap);
    append(s, PLAN, `\nПроба: \`abcdef1\`, [красный запуск](${RUN}1), рядом [CI](${RUN}2), который раньше упал.\n`);
    const red = (run) => ciClaims(s).find((c) => c.run === run)?.red;
    marks = `${red('1')}, ${red('2')}`;
  } catch (e) { marks += ': ' + e.message; }
  if (marks !== 'true, false') bad++;
  lines.push(`${marks === 'true, false' ? 'OK  ' : 'BAD '} решение по запуску: красной считается ссылка с текстом «красный запуск», а не слово «упал» рядом: ${marks}`);
  return { lines, bad, spoiled: SPOILED.length, legit: LEGIT.length, judge: JUDGE.length + 1 };
}
