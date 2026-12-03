// Деление файла на разделы, сборка обратно, адреса ссылок.
import { families, familyOfFile, HEADER_OPEN, HEADER_CLOSE } from './manifest.mjs';
import { mapLinks, splitTarget, resolveFrom, relFrom } from './lib.mjs';

// Раздел сравнивается без пустых строк в конце: они разделяют разделы и текстом не считаются.
export const norm = (s) => s.replace(/\n+$/, '') + '\n';

// Режет LF-текст по объявленным строкам. Строка раздела обязана быть целой строкой и встречаться один раз.
export function cut(text, segments) {
  const T = '\n' + text;
  const pos = segments.map((s, i) => {
    if (s.start === null) {
      if (i !== 0) throw new Error('start=null допустим только у первого раздела');
      return 0;
    }
    const needle = '\n' + s.start + '\n';
    const first = T.indexOf(needle);
    if (first < 0) throw new Error(`нет строки раздела: ${s.start}`);
    if (T.indexOf(needle, first + 1) >= 0) throw new Error(`строка раздела не единственная: ${s.start}`);
    return first;
  });
  for (let i = 1; i < pos.length; i++) if (pos[i] <= pos[i - 1]) throw new Error('разделы объявлены не по порядку текста');
  if (pos[0] !== 0) throw new Error(`перед первым разделом есть текст: ${segments[0].start}`);
  return segments.map((s, i) => ({ part: s.part, start: s.start, index: pos[i], text: text.slice(pos[i], i + 1 < pos.length ? pos[i + 1] : text.length) }));
}

const ANCHOR = /<a\s+(?:id|name)="([^"]+)"\s*>/g;
export const explicitIds = (text) => [...text.matchAll(ANCHOR)].map((m) => m[1]);

// Какой части принадлежит каждый явный якорь исходного файла.
export function ownerMap(fam, origText) {
  const map = new Map();
  for (const seg of cut(origText, fam.segments)) {
    for (const id of explicitIds(seg.text)) {
      if (map.has(id)) throw new Error(`якорь ${id} объявлен дважды в ${fam.orig}`);
      map.set(id, seg.part);
    }
  }
  return map;
}

// Строки-заголовки части лежат между двумя метками; после закрывающей метки одна пустая строка.
export const buildHeader = (text) => `${HEADER_OPEN}\n${text}\n\n${HEADER_CLOSE}\n\n`;
export function stripHeader(text) {
  const a = text.indexOf(HEADER_OPEN + '\n');
  if (a < 0) return { ok: false, why: 'нет открывающей метки строк-заголовков' };
  if (a !== 0 && text[a - 1] !== '\n') return { ok: false, why: 'метка стоит не с начала строки' };
  if (text.indexOf(HEADER_OPEN, a + 1) >= 0) return { ok: false, why: 'открывающая метка встречается дважды' };
  const closing = '\n' + HEADER_CLOSE + '\n\n';
  const b = text.indexOf(closing, a);
  if (b < 0) return { ok: false, why: 'нет закрывающей метки с пустой строкой после неё' };
  const end = b + closing.length;
  return { ok: true, body: text.slice(0, a) + text.slice(end), header: text.slice(a, end) };
}

// Каноническая запись адресов. Ссылка внутрь делёного файла записывается через его исходное имя,
// ссылка внутри своей семьи как #якорь. Так сравниваются тексты до и после деления: всё, кроме адресов, дословно.
export function canon(text, file) {
  const own = familyOfFile(file);
  return mapLinks(text, (target) => {
    const { p, frag } = splitTarget(target);
    const resolved = p ? resolveFrom(file, p) : file;
    const fam = familyOfFile(resolved);
    if (!fam) return target;
    if (fam === own) return frag !== null ? `#${frag}` : relFrom(file, fam.orig);
    return relFrom(file, fam.orig) + (frag !== null ? `#${frag}` : '');
  });
}

// Перенаправление ссылок: адрес с якорем ведёт в часть, где этот якорь лежит; адрес без якоря в главную часть.
export function makeRewriter(owners) {
  return function rewrite(text, file, origFile = file) {
    let count = 0;
    const out = mapLinks(text, (target) => {
      const { p, frag } = splitTarget(target);
      const resolved = p ? resolveFrom(origFile, p) : origFile;
      const fam = families.find((f) => f.orig === resolved);
      if (!fam) return target;
      let dest = fam.main;
      if (frag !== null) {
        dest = owners.get(fam.orig).get(frag);
        if (!dest) throw new Error(`${origFile}: ссылка ${target} ведёт к якорю, которого нет среди явных якорей ${fam.orig}`);
      }
      const next = dest === file && !p ? target : relFrom(file, dest) + (frag !== null ? `#${frag}` : '');
      if (next !== target) count++;
      return next;
    });
    return { text: out, count };
  };
}
