// Общие функции сверки набора docs/spec. Диск и git только читаются.
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
export const repo = (process.env.SPEC_REPO || path.resolve(here, '../..')).replace(/\\/g, '/');
export const DIR = 'docs/spec/';
export const LIMIT = 18000;
export const REPO_SLUG = 'Glebsky/terminal-mcp';

export const git = (...args) => execFileSync('git', ['-C', repo, ...args], { encoding: 'utf8', maxBuffer: 1 << 27, stdio: ['ignore', 'pipe', 'pipe'] });
export const toLF = (s) => s.replace(/\r\n/g, '\n');

// Длина файла: знаки текста, перевод строки считается за два (как CRLF на ПК владельца).
// Так число одно и то же на любой ОС и при любых настройках git.
export const sizeOf = (lf) => [...lf].length + (lf.match(/\n/g) || []).length;

// Документы, в которых проверяются ссылки.
export const isDoc = (p) => /\.md$/i.test(p) && !/(^|\/)node_modules\//.test(p);

// Набор в памяти: тексты документов (с переводом строки LF) и список всех путей копии.
export function makeSnap(md, paths) {
  const dirs = new Set();
  for (const p of paths) {
    let d = path.posix.dirname(p);
    while (d !== '.' && !dirs.has(d)) { dirs.add(d); d = path.posix.dirname(d); }
  }
  const has = (p) => {
    const q = p.replace(/\/+$/, '');
    return q === '' || q === '.' || paths.has(q) || dirs.has(q);
  };
  return { md, paths, has };
}
export const cloneSnap = (s) => makeSnap(new Map(s.md), new Set(s.paths));

// Рабочая копия: файлы под git и новые файлы, не попавшие под .gitignore.
export function loadWorkingCopy() {
  const md = new Map();
  const paths = new Set();
  for (const p of git('ls-files', '-co', '--exclude-standard', '-z').split('\0').filter(Boolean)) {
    const full = path.join(repo, p);
    if (!fs.existsSync(full)) continue;
    paths.add(p);
    if (isDoc(p)) md.set(p, toLF(fs.readFileSync(full, 'utf8')));
  }
  return makeSnap(md, paths);
}

// Ссылки Markdown вида ](цель) и ](цель "подпись"). Цель без пробелов; внешние адреса пропускаются.
const LINK = /\]\(([^()\s]+)((?:\s+"[^"]*")?)\)/g;
export const isExternal = (t) => /^[a-z][a-z0-9+.-]*:/i.test(t);
export function links(text) {
  const out = [];
  for (const m of text.matchAll(LINK)) {
    if (isExternal(m[1])) continue;
    out.push({ target: m[1], line: text.slice(0, m.index).split('\n').length });
  }
  // Ссылки-сноски `[метка]: цель` и адреса в href и src. Блоки кода и код в строке пропускаются: там это примеры.
  for (const { l, n } of outsideFences(text)) {
    const plain = l.replace(/`[^`]*`/g, '');
    const def = /^ {0,3}\[(?!\^)[^\]\n]+\]:\s+<?([^\s>]+)>?/.exec(plain);
    if (def && !isExternal(def[1])) out.push({ target: def[1], line: n });
    for (const m of plain.matchAll(/\b(?:href|src)=["']([^"'\s]+)["']/g)) if (!isExternal(m[1])) out.push({ target: m[1], line: n });
  }
  return out;
}
export function mapLinks(text, fn) {
  return text.replace(LINK, (whole, target, title) => (isExternal(target) ? whole : `](${fn(target)}${title})`));
}
export function splitTarget(t) {
  const i = t.indexOf('#');
  return i < 0 ? { p: t, frag: null } : { p: t.slice(0, i), frag: t.slice(i + 1) };
}
export const decode = (s) => { try { return decodeURIComponent(s); } catch { return s; } };
export const resolveFrom = (fromFile, p) => path.posix.normalize(path.posix.join(path.posix.dirname(fromFile), p));
export function relFrom(fromFile, toFile) {
  const r = path.posix.relative(path.posix.dirname(fromFile), toFile);
  return r || path.posix.basename(toFile);
}

// Якоря: явные <a id="…"> где угодно в тексте и адреса заголовков по правилу GitHub.
export const slug = (h) => h.trim().toLowerCase().replace(/[^\p{L}\p{N}\p{M}\p{Pc} \-]/gu, '').replace(/ /g, '-');
export function anchors(text) {
  const explicit = [];
  for (const m of text.matchAll(/<a\s+(?:id|name)="([^"]+)"\s*>/g)) explicit.push({ id: m[1], index: m.index });
  const headings = [];
  const seen = new Map();
  let inFence = false;
  let pos = 0;
  for (const line of text.split('\n')) {
    if (/^(```|~~~)/.test(line)) inFence = !inFence;
    const m = !inFence && /^(#{1,6}) +(.*?)\s*#*\s*$/.exec(line);
    if (m) {
      const base = slug(m[2].replace(/\[([^\]]*)\]\([^)]*\)/g, '$1'));
      const n = seen.get(base) || 0;
      seen.set(base, n + 1);
      headings.push({ id: n ? `${base}-${n}` : base, index: pos, text: m[2] });
    }
    pos += line.length + 1;
  }
  return { explicit, headings };
}

// Раздел документа: от заголовка с этим названием до следующего заголовка того же или старшего уровня.
export function section(text, title) {
  const lines = text.split('\n');
  const level = (l) => (/^(#{1,6}) /.exec(l) || [])[1]?.length ?? 0;
  const i = lines.findIndex((l) => level(l) && l.replace(/^#+ +/, '').trim() === title);
  if (i < 0) return null;
  let j = i + 1;
  while (j < lines.length && !(level(lines[j]) && level(lines[j]) <= level(lines[i]))) j++;
  return lines.slice(i, j).join('\n');
}

// Строки вне блоков кода, с номерами.
export function outsideFences(text) {
  const out = [];
  let inFence = false;
  text.split('\n').forEach((l, i) => {
    if (/^\s*(```|~~~)/.test(l)) { inFence = !inFence; return; }
    if (!inFence) out.push({ l, n: i + 1 });
  });
  return out;
}
