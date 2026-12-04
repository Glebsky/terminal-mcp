// Постоянные правила набора docs/spec. Чистые функции: получают набор как «путь → текст» и реестр, диск и сеть не трогают.
import { DIR, LIMIT, REPO_SLUG, sizeOf, links, splitTarget, resolveFrom, decode, anchors, section, outsideFences } from './lib.mjs';

const PLAN = DIR + 'PLAN.md';
const README = DIR + 'README.md';
export const STATES = ['не начат', 'следующий', 'в работе', 'сделан, ждёт приёмки', 'принят'];
export const ACCEPT_HINT = 'node scripts/spec-check/spec-check.mjs --accept';
export const setFiles = (snap) => [...snap.md.keys()].filter((f) => f.startsWith(DIR) && !f.slice(DIR.length).includes('/')).sort();

// ---------- SET: состав набора равен карте файлов в README ----------
function checkSet(snap, fail, note) {
  const set = setFiles(snap);
  const readme = snap.md.get(README);
  if (!readme) { fail(`нет ${README}`); return; }
  const map = section(readme, 'Карта файлов');
  if (map === null) { fail('в README нет раздела «Карта файлов»'); return; }
  const listed = new Set([README]);
  for (const l of links(map)) {
    const { p } = splitTarget(l.target);
    if (!p) continue;
    const f = resolveFrom(README, decode(p));
    if (f.startsWith(DIR) && /\.md$/i.test(f)) listed.add(f);
  }
  for (const f of set) if (!listed.has(f)) fail(`${f}: файла нет в карте файлов README`);
  for (const f of listed) if (!snap.md.has(f)) fail(`${f}: назван в карте файлов README, а файла нет`);
  for (const p of snap.paths) {
    if (!p.startsWith(DIR)) continue;
    if (p.slice(DIR.length).includes('/')) fail(`${p}: в наборе нет вложенных папок`);
    else if (!/\.md$/i.test(p)) fail(`${p}: в наборе лежит не документ`);
  }
  note(`файлов в наборе: ${set.length}`);
}

// ---------- LEN: файл набора читается целиком ----------
function checkLen(snap, fail, note) {
  let max = ['', 0];
  for (const f of setFiles(snap)) {
    const n = sizeOf(snap.md.get(f));
    if (n > max[1]) max = [f, n];
    if (n > LIMIT) fail(`${f}: ${n} знаков`);
  }
  note(`самый длинный: ${max[0]}, ${max[1]} знаков (перевод строки считается за два)`);
}

// ---------- LINKS: ссылки ведут к существующим файлам и якорям ----------
export function checkLinks(snap, fail, note) {
  const cache = new Map();
  const info = (f) => {
    if (!cache.has(f)) {
      const a = anchors(snap.md.get(f));
      cache.set(f, { all: new Set([...a.explicit.map((x) => x.id), ...a.headings.map((x) => x.id)]), explicit: a.explicit.map((x) => x.id) });
    }
    return cache.get(f);
  };
  let total = 0;
  for (const [f, text] of snap.md) {
    for (const l of links(text)) {
      total++;
      const { p, frag } = splitTarget(l.target);
      const file = p ? resolveFrom(f, decode(p)) : f;
      if (!snap.has(file)) { fail(`${f}:${l.line}: ${l.target}: нет файла`); continue; }
      if (frag && snap.md.has(file) && !info(file).all.has(decode(frag))) fail(`${f}:${l.line}: ${l.target}: нет якоря`);
    }
    if (f.startsWith(DIR)) {
      const ids = info(f).explicit;
      for (const id of new Set(ids.filter((x, i) => ids.indexOf(x) !== i))) fail(`${f}: якорь ${id} объявлен дважды`);
    }
  }
  note(`относительных ссылок: ${total} в ${snap.md.size} документах`);
}

// ---------- IDS: номера требований и критериев не пропадают ----------
// Номер принадлежит разделу: семья файла (BASELINE, SPEC-011, LOG-011) и ближайший якорь выше по тексту.
// Считаются все упоминания в разделе; запись «G9–G11» называет и G10.
const FAMILY = /^(BASELINE|LOG-\d+|SPEC-\d+)/;
const PFX = '(?:FR|NFR|AC|T|R|B|F|G|H|S|M|N|K)';
const EDGE = '(?<![\\p{L}\\p{N}_\\-/.#])';
const ID = new RegExp(`${EDGE}${PFX}-?\\d+(?:\\.\\d+)*[a-z]?(?![\\p{L}\\p{N}_])`, 'gu');
const RANGE = new RegExp(`${EDGE}(${PFX}-?)(\\d+)[–—-]\\1(\\d+)(?![\\p{L}\\p{N}_.])`, 'gu');
export function idMap(snap) {
  const map = new Map();
  for (const f of setFiles(snap)) {
    const fam = FAMILY.exec(f.slice(DIR.length));
    if (!fam) continue;
    let anchor = '';
    for (const line of snap.md.get(f).split('\n')) {
      const a = /^<a id="([^"]+)"><\/a>\s*$/.exec(line);
      if (a) { anchor = a[1]; continue; }
      const key = `${fam[1]}#${anchor}`;
      const add = (t) => { if (!map.has(key)) map.set(key, new Set()); map.get(key).add(t); };
      for (const m of line.matchAll(ID)) add(m[0]);
      for (const m of line.matchAll(RANGE)) {
        const from = Number(m[2]);
        const to = Number(m[3]);
        if (to > from && to - from <= 60) for (let i = from; i <= to; i++) add(m[1] + i);
      }
    }
  }
  return map;
}
function checkIds(snap, reg, fail, note) {
  if (!reg) { fail('нет реестра scripts/spec-check/registry.json'); return; }
  const now = idMap(snap);
  let total = 0;
  let fresh = 0;
  for (const [key, list] of Object.entries(reg.ids)) {
    for (const t of list) {
      total++;
      if (!now.get(key)?.has(t)) fail(`пропал номер ${t} (раздел ${key})`);
    }
  }
  for (const [key, set] of now) {
    for (const t of set) if (!reg.ids[key]?.includes(t)) { fresh++; fail(`новый номер ${t} (раздел ${key}) не записан в реестр`); }
  }
  if (fresh) note(`новые номера записывает команда: ${ACCEPT_HINT}`);
  note(`номеров в реестре: ${total}, разделов: ${Object.keys(reg.ids).length}`);
}

// ---------- CI: ссылки на запуски GitHub Actions ----------
const RUN_ANY = /(?:\[([^\]]*)\]\()?(https?:\/\/github\.com\/[^\s)>\]]*actions\/runs\/[^\s)>\]]*)/g;
const RUN_OK = new RegExp(`^https://github\\.com/${REPO_SLUG}/actions/runs/(\\d+)$`);
export function ciClaims(snap) {
  const out = [];
  for (const f of setFiles(snap)) {
    snap.md.get(f).split('\n').forEach((l, i) => {
      const found = [...l.matchAll(RUN_ANY)];
      if (!found.length) return;
      const shas = [...l.matchAll(/`([0-9a-f]{7,40})`/g)].map((m) => m[1]);
      for (const m of found) {
        const url = m[2].replace(/[.,;:]+$/, '');
        // Красным запуск называет только текст самой ссылки: [красный запуск](адрес). Слова рядом ничего не меняют.
        const red = /красн|упал|не прош/i.test(m[1] ?? '');
        out.push({ file: f, line: i + 1, url, run: RUN_OK.exec(url)?.[1] ?? null, shas, red });
      }
    });
  }
  return out;
}
function checkCi(snap, reg, fail, note) {
  const claims = ciClaims(snap);
  for (const c of claims) {
    if (!c.run) fail(`${c.file}:${c.line}: ссылка на запуск не вида https://github.com/${REPO_SLUG}/actions/runs/<номер>: ${c.url}`);
    if (!c.shas.length) fail(`${c.file}:${c.line}: в строке со ссылкой на запуск не назван коммит`);
  }
  const have = new Set(claims.map((c) => c.run).filter(Boolean));
  if (!reg) { fail('нет реестра scripts/spec-check/registry.json'); return; }
  let fresh = 0;
  for (const r of reg.runs) if (!have.has(r)) fail(`пропала ссылка на запуск ${r}`);
  for (const r of have) if (!reg.runs.includes(r)) { fresh++; fail(`новый запуск ${r} не записан в реестр`); }
  if (fresh) note(`новые запуски записывает команда: ${ACCEPT_HINT}`);
  note(`ссылок на запуски: ${claims.length}, разных запусков: ${have.size}`);
}

// Решение по одной ссылке на запуск по данным GitHub. Чистая функция: сеть спрашивает spec-check.mjs.
// x: { blocked } когда GitHub не ответил, { missing } когда запуска нет, иначе { sha, status, conclusion }.
export function judgeRun(c, x) {
  if (x.blocked) return { blocked: x.blocked, fails: [] };
  if (x.missing) return { fails: ['на GitHub такого запуска нет'] };
  const fails = [];
  if (!c.shas.some((s) => x.sha.startsWith(s))) fails.push(`шёл на коммите ${x.sha.slice(0, 7)}, а в строке названы ${c.shas.join(', ') || 'никакие'}`);
  const green = x.status === 'completed' && x.conclusion === 'success';
  if (x.status !== 'completed') fails.push(`ещё не завершён (${x.status})`);
  else if (c.red && green) fails.push('записан как красный, а на GitHub он зелёный');
  else if (!c.red && !green) fails.push(`итог ${x.conclusion}, а записан как зелёный`);
  return { fails };
}

// ---------- STEPS: таблицы шагов в PLAN ----------
const STEP = /(?<![\d.])\d\.\d(?![\d.])|П\.\d/g;
const RSTEP = /(?<![\p{L}\p{N}_-])R\d[a-z]?(?:, часть \d)?/gu;
const cells = (l) => l.trim().replace(/^\|/, '').replace(/\|$/, '').split('|').map((s) => s.trim());
const stateWord = (s) => STATES.find((w) => s === w || (s.startsWith(w) && !/[\p{L}\p{N}]/u.test(s[w.length])));
export function stepRows(plan, fail = () => {}) {
  const rows = [];
  const lines = plan.split('\n');
  for (let i = 0; i < lines.length; i++) {
    if (!lines[i].startsWith('|')) continue;
    const head = cells(lines[i]);
    if (head[0] !== 'Шаг' || head[head.length - 1] !== 'Состояние') continue;
    const dep = head.indexOf('Зависит от');
    if (dep < 0) fail(`PLAN:${i + 1}: в таблице шагов нет колонки «Зависит от»`);
    for (i += 2; i < lines.length && lines[i].startsWith('|'); i++) {
      const c = cells(lines[i]);
      if (c.length !== head.length) { fail(`PLAN:${i + 1}: в строке шага ${c.length} ячеек вместо ${head.length}`); continue; }
      const num = /^(\d)\.(\d)/.exec(c[0]);
      const par = /^П\.(\d)/.exec(c[0]);
      const rk = !num && !par ? /^R(\d)([a-z]?)(?:, часть (\d))?/.exec(c[0]) : null;
      rows.push({
        line: i + 1,
        name: c[0],
        id: num ? num[0] : par ? par[0] : null,
        order: num ? Number(num[1]) * 10 + Number(num[2]) : par ? 1000 + Number(par[1]) : null,
        // Шаг с буквой R: «R2a», «R3a, часть 1». Порядок: номер, буква, часть.
        rname: rk ? rk[0] : null,
        rbase: rk ? `R${rk[1]}${rk[2]}` : null,
        rorder: rk ? Number(rk[1]) * 10000 + (rk[2] ? rk[2].charCodeAt(0) - 96 : 0) * 100 + Number(rk[3] ?? 0) : null,
        // У строки вида «1.2 · R3b» имя с буквой R служит вторым именем шага.
        aliases: num || par ? [...c[0].matchAll(RSTEP)].map((m) => m[0]) : [],
        deps: dep < 0 ? '' : c[dep],
        state: c[c.length - 1],
      });
    }
  }
  return rows;
}
function checkSteps(snap, fail, note) {
  const plan = snap.md.get(PLAN);
  if (!plan) { fail(`нет ${PLAN}`); return; }
  const rows = stepRows(plan, fail);
  if (!rows.length) { fail('в PLAN нет таблиц шагов с колонками «Шаг» … «Состояние»'); return; }
  const seen = new Set();
  const before = new Set();
  let last = -1;
  let lastR = -1;
  for (const r of rows) {
    if (!stateWord(r.state)) fail(`шаг ${r.name}: состояние «${r.state.slice(0, 40)}» начинается не с разрешённого слова (${STATES.join(' / ')})`);
    if (seen.has(r.name)) fail(`шаг ${r.name} записан дважды`);
    seen.add(r.name);
    const key = r.id ?? r.rname;
    if (key === null) { fail(`шаг «${r.name.slice(0, 30)}»: номер шага должен быть вида 0.1, П.1 или R1`); continue; }
    if (r.id !== null) {
      if (r.order <= last) fail(`шаг ${r.id} стоит не по порядку`);
      last = r.order;
    } else {
      if (r.rorder <= lastR) fail(`шаг ${r.rname} стоит не по порядку`);
      lastR = r.rorder;
    }
    const deps = r.deps.split(/\.\s/)[0];
    for (const m of [...deps.matchAll(STEP), ...deps.matchAll(RSTEP)]) {
      if (!before.has(m[0])) fail(`шаг ${key} зависит от шага ${m[0]}, которого нет выше по плану`);
    }
    before.add(key);
    if (r.rbase) before.add(r.rbase);
    for (const a of r.aliases) before.add(a);
  }
  const now = section(plan, 'Сейчас');
  if (now === null) { fail('в PLAN нет раздела «Сейчас»'); return; }
  for (const [label, word] of [['В работе', 'в работе'], ['Следующий', 'следующий']]) {
    const line = new RegExp(`^- \\*\\*${label}:\\*\\*(.*)$`, 'm').exec(now);
    if (!line) { fail(`в разделе «Сейчас» нет строки «${label}»`); continue; }
    const named = new Set();
    for (const m of line[1].matchAll(/шаг(?:и)?\s+((?:\d\.\d|П\.\d)(?:(?:\s*,\s*|\s+и\s+)(?:\d\.\d|П\.\d))*)/g)) for (const x of m[1].matchAll(STEP)) named.add(x[0]);
    const inTable = new Set(rows.filter((r) => r.id !== null && stateWord(r.state) === word).map((r) => r.id));
    const show = (s) => [...s].sort().join(', ') || 'ничего';
    if (show(named) !== show(inTable)) fail(`раздел «Сейчас» называет «${label}»: ${show(named)}; в таблице шагов «${word}»: ${show(inTable)}`);
  }
  note(`шагов в таблицах: ${rows.length}`);
}

// ---------- STATE: состояние и флажки задач записаны только в PLAN ----------
function checkState(snap, fail, note) {
  let n = 0;
  for (const f of setFiles(snap)) {
    if (f === PLAN) continue;
    n++;
    for (const { l, n: line } of outsideFences(snap.md.get(f))) {
      if (/^\s*(?:[-*+]|\d+\.)\s+\[[ xX]\]\s/.test(l)) fail(`${f}:${line}: флажок задачи вне PLAN`);
      if (l.startsWith('|') && cells(l).some((c) => /^\**(Состояние|Статус)\**$/.test(c))) fail(`${f}:${line}: колонка состояния вне PLAN`);
      if (/^\**(Статус|Состояние)\**[^:\n]{0,80}:/.test(l) && !l.includes('](PLAN.md')) fail(`${f}:${line}: строка состояния вне PLAN (допустима только ссылка на PLAN)`);
    }
  }
  note(`файлов проверено: ${n}`);
}

export const RULES = [
  ['SET', 'состав набора равен карте файлов в README', (s, r, f, n) => checkSet(s, f, n)],
  ['LEN', `каждый файл набора не длиннее ${LIMIT} знаков`, (s, r, f, n) => checkLen(s, f, n)],
  ['LINKS', 'ссылки ведут к существующим файлам и якорям, якоря не повторяются', (s, r, f, n) => checkLinks(s, f, n)],
  ['IDS', 'номера требований и критериев не пропали', (s, r, f, n) => checkIds(s, r, f, n)],
  ['CI', 'ссылки на запуски CI правильного вида и не пропали', (s, r, f, n) => checkCi(s, r, f, n)],
  ['STEPS', 'шаги в PLAN: разрешённые состояния, порядок, зависимости, раздел «Сейчас»', (s, r, f, n) => checkSteps(s, f, n)],
  ['STATE', 'состояние и флажки задач записаны только в PLAN', (s, r, f, n) => checkState(s, f, n)],
];

export function runRules(snap, reg, rules = RULES) {
  return rules.map(([id, title, fn]) => {
    const fails = [];
    const notes = [];
    try { fn(snap, reg, (m) => fails.push(m), (m) => notes.push(m)); } catch (e) { fails.push('правило не выполнилось: ' + e.message); }
    return { id, title, fails, notes };
  });
}

// Реестр только пополняется: к записанным номерам и запускам добавляются новые.
const natural = (a, b) => a.localeCompare(b, 'en', { numeric: true });
export function growRegistry(snap, old) {
  const now = idMap(snap);
  const ids = {};
  for (const k of [...new Set([...Object.keys(old?.ids ?? {}), ...now.keys()])].sort(natural)) {
    ids[k] = [...new Set([...(old?.ids?.[k] ?? []), ...(now.get(k) ?? [])])].sort(natural);
  }
  const runs = [...new Set([...(old?.runs ?? []), ...ciClaims(snap).map((c) => c.run).filter(Boolean)])].sort(natural);
  return { ids, runs };
}
export function printRegistry(reg) {
  const ids = Object.entries(reg.ids).map(([k, v]) => `    ${JSON.stringify(k)}: ${JSON.stringify(v)}`).join(',\n');
  const runs = reg.runs.map((r) => `    ${JSON.stringify(r)}`).join(',\n');
  return `{\n  "ids": {\n${ids}\n  },\n  "runs": [\n${runs}\n  ]\n}\n`;
}
