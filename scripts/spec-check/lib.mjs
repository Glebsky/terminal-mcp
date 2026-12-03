// Общие функции сверки набора docs/spec. Только чтение: git show, git ls-files и файлы рабочей копии.
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';

export const repo = (process.env.SPEC_REPO || path.resolve(import.meta.dirname, '../..')).replace(/\\/g, '/');
export const git = (...args) => execFileSync('git', ['-C', repo, ...args], { encoding: 'utf8', maxBuffer: 1 << 27 });
export const toLF = (s) => s.replace(/\r\n/g, '\n');
export const showBase = (base, p) => git('show', `${base}:${p}`);
export const existsWork = (p) => fs.existsSync(path.join(repo, p));
export const readWorkRaw = (p) => fs.readFileSync(path.join(repo, p), 'utf8');
export const readWork = (p) => toLF(readWorkRaw(p));
export const tracked = () => git('ls-files', '-z').split('\0').filter(Boolean);
export const chars = (s) => [...s].length;

// Документы, в которых проверяются и переписываются ссылки.
export const isDoc = (p) => /\.md$/i.test(p) && !/^node_modules\//.test(p);

// Ссылки Markdown вида ](цель). Цель без пробелов; внешние адреса пропускаются.
const LINK = /\]\(([^()\s]+)\)/g;
export const isExternal = (t) => /^[a-z][a-z0-9+.-]*:/i.test(t);
export function links(text) {
  const out = [];
  for (const m of text.matchAll(LINK)) {
    const target = m[1];
    if (isExternal(target)) continue;
    out.push({ target, index: m.index + 2, line: text.slice(0, m.index).split('\n').length });
  }
  return out;
}
export function mapLinks(text, fn) {
  return text.replace(LINK, (whole, target) => (isExternal(target) ? whole : `](${fn(target)})`));
}
export function splitTarget(t) {
  const i = t.indexOf('#');
  return i < 0 ? { p: t, frag: null } : { p: t.slice(0, i), frag: t.slice(i + 1) };
}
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
export function anchorSet(text) {
  const a = anchors(text);
  return new Set([...a.explicit.map((x) => x.id), ...a.headings.map((x) => x.id)]);
}
