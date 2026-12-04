// Сверка набора docs/spec. Одна команда: node scripts/spec-check/spec-check.mjs
//   --online  дополнительно сверить ссылки на запуски CI с GitHub (нужна сеть; в Actions берётся GITHUB_TOKEN)
//   --accept  дописать в реестр новые номера и запуски (единственное, что пишет на диск)
// Что проверяется и почему: docs/spec/SPEC-000-spec-set.md
import fs from 'node:fs';
import path from 'node:path';
import { repo, git, loadWorkingCopy, REPO_SLUG } from './lib.mjs';
import { runRules, growRegistry, printRegistry, ciClaims } from './rules.mjs';
import { runSelftest } from './selftest.mjs';
import { gitReader, runSplitCheck, selftestSplit, BASE, SPLIT } from './split-check.mjs';

const args = new Set(process.argv.slice(2));
for (const a of args) {
  if (!['--online', '--accept'].includes(a)) { console.error(`Неизвестный ключ ${a}. Допустимы: --online, --accept.`); process.exit(2); }
}

const REG = path.join(repo, 'scripts/spec-check/registry.json');
const snap = loadWorkingCopy();
let reg = fs.existsSync(REG) ? JSON.parse(fs.readFileSync(REG, 'utf8')) : null;
const count = (r) => (r ? Object.values(r.ids).reduce((n, v) => n + v.length, 0) : 0);

if (args.has('--accept')) {
  const next = growRegistry(snap, reg);
  const text = printRegistry(next);
  if (!reg || text !== printRegistry(reg)) {
    fs.writeFileSync(REG, text);
    console.log(`Реестр пополнен: номеров ${count(reg)} → ${count(next)}, запусков ${reg?.runs.length ?? 0} → ${next.runs.length}.\n`);
  } else console.log('Реестр уже полон, файл не менялся.\n');
  reg = next;
}

function show(results) {
  let bad = 0;
  for (const r of results) {
    if (r.fails.length) bad++;
    console.log(`${r.fails.length ? 'FAIL' : 'PASS'}  ${r.id.padEnd(5)} ${r.title}`);
    r.fails.slice(0, 12).forEach((m) => console.log(`        - ${m}`));
    if (r.fails.length > 12) console.log(`        … и ещё ${r.fails.length - 12}`);
    r.notes.forEach((m) => console.log(`        · ${m}`));
  }
  return bad;
}

// Запуск обязан существовать, идти на коммите, названном в той же строке, и быть зелёным,
// если строка сама не называет его красным. Недоступный API не считается ошибкой набора: проверка помечается как пропущенная.
async function online(claims) {
  const token = process.env.GITHUB_TOKEN || process.env.GH_TOKEN || '';
  const headers = { 'User-Agent': 'spec-check', Accept: 'application/vnd.github+json', ...(token ? { Authorization: `Bearer ${token}` } : {}) };
  const get = async (id) => {
    let why = '';
    for (let attempt = 0; attempt < 3; attempt++) {
      try {
        const r = await fetch(`https://api.github.com/repos/${REPO_SLUG}/actions/runs/${id}`, { headers, signal: AbortSignal.timeout(20000) });
        if (r.status === 404) return { missing: true };
        if (r.ok) { const j = await r.json(); return { sha: j.head_sha, status: j.status, conclusion: j.conclusion }; }
        why = `HTTP ${r.status}`;
        if (r.status === 401 || r.status === 403) break;
      } catch (e) { why = e.name; }
      await new Promise((done) => setTimeout(done, 1500 * (attempt + 1)));
    }
    return { blocked: why };
  };
  const runs = [...new Set(claims.map((c) => c.run).filter(Boolean))];
  const info = new Map(await Promise.all(runs.map(async (id) => [id, await get(id)])));
  const fails = [];
  const blocked = new Map();
  let confirmed = 0;
  for (const c of claims) {
    if (!c.run) continue;
    const x = info.get(c.run);
    const at = `${c.file}:${c.line}: запуск ${c.run}`;
    if (x.blocked) { blocked.set(c.run, x.blocked); continue; }
    if (x.missing) { fails.push(`${at}: на GitHub такого запуска нет`); continue; }
    const shaOk = c.shas.some((s) => x.sha.startsWith(s));
    const green = x.status === 'completed' && x.conclusion === 'success';
    if (!shaOk) fails.push(`${at} шёл на коммите ${x.sha.slice(0, 7)}, а в строке названы ${c.shas.join(', ') || 'никакие'}`);
    if (!c.red && !green) fails.push(`${at}: ${x.status}, итог ${x.conclusion}, а записан как зелёный`);
    if (shaOk && (c.red || green)) confirmed++;
  }
  return { fails, blocked, confirmed, total: claims.filter((c) => c.run).length, runs: runs.length };
}

const summary = [];
let ok = true;

console.log('1. Правила набора (рабочая копия)');
const rules = runRules(snap, reg);
const badRules = show(rules);
summary.push(`правил набора прошло ${rules.length - badRules} из ${rules.length}`);
if (badRules) ok = false;

console.log('\n2. Проверка самой сверки: испорченные примеры и законные правки (в памяти, диск не меняется)');
if (badRules) {
  console.log('SKIP  примеры проверяются только на исправном наборе: сначала должны пройти правила из пункта 1');
  summary.push('примеры не проверялись');
} else {
  const st = runSelftest(snap, reg);
  st.lines.forEach((l) => console.log(l));
  summary.push(`примеров верно ${st.spoiled + st.legit - st.bad} из ${st.spoiled + st.legit} (порча ${st.spoiled}, законные правки ${st.legit})`);
  if (st.bad) ok = false;
}

console.log('\n3. Ссылки на запуски CI по данным GitHub');
if (!args.has('--online')) {
  console.log('SKIP  не запрошено (ключ --online)');
} else {
  const o = await online(ciClaims(snap));
  const state = o.fails.length ? 'FAIL' : o.blocked.size ? 'SKIP' : 'PASS';
  console.log(`${state}  запуск существует, шёл на названном коммите и зелёный`);
  o.fails.forEach((m) => console.log(`        - ${m}`));
  if (o.blocked.size) console.log(`        · GitHub не ответил по ${o.blocked.size} запускам из ${o.runs} (${[...new Set(o.blocked.values())].join(', ')}): эти ссылки не проверены`);
  console.log(`        · ссылок подтверждено: ${o.confirmed} из ${o.total}, разных запусков: ${o.runs}`);
  summary.push(`ссылок на CI подтверждено по GitHub ${o.confirmed} из ${o.total}`);
  if (o.fails.length) ok = false;
}

console.log(`\n4. Разовое деление ${BASE.slice(0, 7)} → ${SPLIT.slice(0, 7)} (читаются только эти два коммита)`);
const rd = gitReader();
if (!rd.available()) {
  console.log('SKIP  в этой копии нет истории с этими коммитами (мелкая копия)');
  summary.push('деление не проверялось: нет истории');
} else {
  const split = runSplitCheck(rd);
  const badSplit = show(split);
  const st = selftestSplit(rd);
  st.lines.forEach((l) => console.log(l));
  summary.push(`деление ${BASE.slice(0, 7)} → ${SPLIT.slice(0, 7)}: правил ${split.length - badSplit} из ${split.length}, примеров порчи ${st.total - st.bad} из ${st.total}`);
  if (badSplit || st.bad) ok = false;
}

const sha = (process.env.GITHUB_SHA || git('rev-parse', 'HEAD').trim()).slice(0, 7);
const dirty = git('status', '--porcelain', '--untracked-files=no').trim() ? ' (в рабочей копии есть незакоммиченные правки)' : '';
const verdict = `${ok ? 'СВЕРКА ПРОЙДЕНА' : 'СВЕРКА НЕ ПРОЙДЕНА'} на ${sha}${dirty}: ${summary.join('; ')}.`;
console.log('\n' + verdict);
if (process.env.GITHUB_ACTIONS) {
  console.log(`::${ok ? 'notice' : 'error'} title=Spec set check::${verdict.replace(/%/g, '%25').replace(/\r/g, '%0D').replace(/\n/g, '%0A')}`);
}
process.exit(ok ? 0 : 1);
