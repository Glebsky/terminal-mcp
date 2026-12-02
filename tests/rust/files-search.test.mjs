// SPEC-011 R3a part 2: file_search. The TS server is the oracle: both servers get the same calls in the same
// order on one prepared tree, and every answer of the Rust server must be the answer of the TS server.
import test from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { isDeepStrictEqual } from 'node:util';
import { start, NATIVE_TOOLS, nativeCatalog } from './_native.mjs';
import { connect, toolContract } from '../conformance/_client.mjs';
import { MARKER, ask, body, comparer, kind, refusals, servers, stopNative } from './_pair.mjs';

const PRIVATE = '# private fixture phrase NEEDLE\n';
const EMOJI = '\u{1f600}';
const delay = ms => new Promise(resolve => setTimeout(resolve, ms));
const system = name => path.join(process.env.SystemRoot, 'System32', name);
const codes = text => Array.from({ length: text.length }, (_, i) => text.charCodeAt(i));
const wide = (units, big = false) => Buffer.from(units.flatMap(u => big ? [u >> 8, u & 255] : [u & 255, u >> 8]));
const names = async dir => (await fs.readdir(dir, { recursive: true })).sort();
const spoken = lines => lines.filter(l => l.startsWith('[AUDIT] ')).map(l => l.replace(/^\[AUDIT\] \S+ \| /, ''));
// One folder and one file that a test may close to everyone, and must open again before the tree is removed.
const DENIED = ['hay/closed', 'hay/shut.txt'];
const everyone = (f, rel, ...change) => execFileSync(system('icacls.exe'), [f.at(rel), ...change], { stdio: 'ignore', windowsHide: true });

const NAMES = ['a.ts', 'b.TS', 'c.tsx', 'config.json', 'my-config.yaml', '[x].txt', 'plus+.txt', 'sp ace.txt', 'caret^.txt', 'dollar$.txt', '{c}.txt', '(p).txt', 'x.y.z', 'noext'];
const GLOBS = ['*.txt', '*.TXT', '*.*', '?1.txt', '*.ts', '*.t?', '*config*', '[x].txt', 'plus+.txt', '*^*', '*$.txt', '{c}.txt', '(p).txt', 'x.y.z', '*', 'sp ace.txt',
  'noext', '*.', 'NOEXT', '*x*', '?', '??.txt', '*.json|*.yaml', 'a.ts ', '\\', '*\\*', EMOJI, '**', '*.t*x*'];
const TABLE = [
  'word wordy sword', 'ёж ёжик', 'ABC ЯБВ abc ябв', 'foo', 'fooX', 'Xfoo', 'preNEEDLE XNEEDLE', 'NEEDLENEEDLE', EMOJI + ' smile', '\u00df \u1e9e SS ss',
  'kelvin \u212a k K', 'long \u017f s S', 'dotless \u0131 i I \u0130', 'sigma \u03c2 \u03c3 \u03a3', 'micro \u00b5 \u03bc \u039c', 'dz \u01c6 \u01c5 \u01c4',
  '2024-12-02 at 12:34', 'a.b a+b a*b axb', 'tab\there', '"quoted" \'single\' back\\slash', 'aaa bbb abab', '{curly} [square] (round) p{L} u{1F600}',
  'A/B k<a> x-y', 'end',
];
const LONG = [
  'a'.repeat(3993) + 'NEEDLE', 'a'.repeat(3994) + 'NEEDLE', 'a'.repeat(3995) + 'NEEDLE', 'b'.repeat(5000) + 'NEEDLE' + 'b'.repeat(5000),
  'START' + 'c'.repeat(8000) + 'END', 'e'.repeat(2500) + 'd'.repeat(1500) + 'e'.repeat(2500), 'e'.repeat(2800) + 'd'.repeat(1500) + 'e'.repeat(2500),
  ' '.repeat(50) + 'y'.repeat(600) + 'NEEDLE' + ' '.repeat(7), 'x' + EMOJI.repeat(300) + 'yNEEDLE' + EMOJI.repeat(300), EMOJI.repeat(300) + 'NEEDLE' + EMOJI.repeat(300),
  'NEEDLE' + 'z'.repeat(2000), 'z'.repeat(2000) + 'NEEDLE', '\u00e9' + EMOJI + 'NEEDLE',
];
// UTF-16 text with a high and a low surrogate that have no partner.
const LONE = codes('NEEDLE ').concat([0xd83d, 0x20, 0x78, 0x0a, 0xde00], codes('NEEDLE'));
// Queries the reference accepts, one per line, exactly as a caller sends them.
const EXPRESSIONS = String.raw`
\bword\b
\bёж\b
[A-Z]+
[А-Я]+
[а-я]+$
^foo$
foo$
^foo
foo\nbar
(?<=pre)NEEDLE
(?<!X)NEEDLE
(?<word>NEEDLE)
(?<w>NEEDLE)\k<w>
(NEEDLE)\1
NEEDLE|
(?:)
.
^.$
^.{2} smile
[😀]
😀+
\ud83d
\ud83d\ude00
\u{1F600}
ß
ss
ẞ
k
\u212a
s
ſ
i
ı
İ
σ
ς
µ
μ
ǆ
ǅ
[k]
[s]
[\u017f]
[^\x00-\x7f]+
\w+$
\W
\d{4}-\d{2}-\d{2}
\d+:\d+
a\.b
a\+b
a.b
\t
\s\s+
\S+$
"quoted"
back\\slash
(a)\1\1
(ab)+
a{3}
b{2,}
a{1,2}?b
[^a-z ]
[\d-x]
[a-]
\x41
\101
\0
\cI
\c
[\b]
\-
\/
a{
a{1
a{,2}
{
}
]
x{1}
{a}
(?=a)*a
(?!foo)\w+
(?=.*end)
\k
\k<a>
\p{L}
[[:alpha:]]
\B
$
^
\b
a|b|c
(a|b)*c
((a))
(?:a|b){2}
.*
.+?
\u0416
[\u0400-\u04ff]+
[^]
[]
\q
\_
\8
(a)\2
\1(a)
[a-\d]
a{2}{
(?<=a){
()
(?<$a_1>x)
(?<ж>ж)\k<ж>
A
Я
я
x-y
^$
 $
^\s
e\b
\bK
K\b
`.split('\n').filter(Boolean);
// Queries the reference refuses: not an expression of JavaScript (Node 22 and 24 agree on these), or a nested quantifier.
const REFUSED = String.raw`
(
)
[
[a
*
+a
?
a**
a|*
(*)
^*
$+
\b+
\B?
{1}
a{1}{2}
a{2,1}
a\
[\
\
[z-a]
[\x7a-\x61]
(?
(?a)
(?<1>a)
(?<>a)
(?<a
(?<a>x)(?<a>y)
(?<a>x)\k
(?<a>x)\k<b>
(?<a>x)\k<1>
(?<a>x)\k<
\k<b>(?<a>x)
(?<=a)*
(?<!a)+
(?<=a)?
(?<=a){2}
(?<=a){2,1}
((a)
a)b(
*(?<a>x)(?<a>y)
(?<a>x)(?<a>y)*
a{99999999999,1}
(?=a){2,1}
x{2,1}?
(?<a>x)\k<a
(?:
(?=
(?<=
(?<
(a|
a**?
a*+
a{2}+
^+a
(?<a b>x)
[a-
[\]
(?<a>x)\k<a>)
a{1,2}{3}
$*
\b{2}
^{2}
(?<=a)*?
{2,1}
(?<a>(?<a>x))
(a+)+
(\w*)*
(a{2,})+
(a+){2,}
x(a*b) *
`.split('\n').filter(Boolean);

// More of G6 on a table of its own: what the `i` flag means without the `u` flag, characters written with a backslash,
// classes, group names and numbers. V8 was asked about each of these beforehand (tests/rust/v8-answers.mjs).
const TABLE2 = [
  'sS s\u017f kK k\u212a \u044f\u042f \u01c5\u01c6 \u00b5\u03bc \u1f80\u1f88 I\u0131 aa aaa',
  'long \u017f \u212a \u0131 \u0130 \u1e9e \u00df \u03c2 \u03c3 \u1c80 \u0432 \u10d0 \u1c90 \u0345 \u1fbe \u03b9 \u2126 \u03c9 \u212b \u00e5 \u03f4 \u1e9b \u1e61 \u0149 \u0178 \u00ff',
  '\u00e0 \u00c0 \u00f7 \u00d7 5 d Q _ \u0661',
  'u{1F600} uu u{2} x4 X4G xG u12 U123G \\c \\C \\c1 \\c_ \\cc a\\c P{L} p{l} K<A>',
  'abcdefghijj abcdefghij\t a\u0002 a\u0008 ab b',
  'ctl \u0001 \u0007 \u0008 \u0011 \u001a \u001f \u007f  0 8 9 \u00018',
  'ls a\u2028b ps a\u2029b cr a\rb zw \u200b \ufeff \u180e \u3000 \u0085 \u00a0',
  '] a] ba] - . * + | ( b-c {,} a{ 1} a{1 } a{1,2 a{,} a{,2} a{ {a} {1 {1, {1,a} x{1,2,3} a{2,1 a$b a^b',
  '\u00e9x _x \u212ak xk kx x\u0301 ' + EMOJI + EMOJI + ' xx xyz xy',
];
// Queries with letters outside ASCII.
const CASED = ['\u017f', '\u212a', '[\u212a]', '\u0131', '\u0130', '\u1e9e', '\u00df', '\u03c2', '\u03a3', '\u1f80', '\u1f88', '\u0390', '\u1c80', '\u0412', '\u10d0', '\u0345', '\u1fbe', '\u0399',
  '\u2126', '\u03a9', '\u212b', '\u00c5', '\u03f4', '\u1e9b', '\u1e60', '\u0149', '\u00ff', '[\u00e0-\u00fe]', '[\u00c0-\u00de]', '(\u044f)\\1', '[\u0430-\u044f]', '[^\u0410-\u042f \\x00-\\xff]',
  '\\b\u212ak', '[' + EMOJI + ']+', '[^' + EMOJI + ' -\\x7f]', EMOJI + '{2}', '\u00e9x'];
const EXPRESSIONS2 = String.raw`
s
k
i
ss
(s)\1
(k)\1
(.)\1
(.)\1$
[a-z]
[A-Z]+$
\w+$
\W
[\W]
[\W_]+
[^\W]+
[^\w]
[\D]
[\S]+
[\w]
[\d]
[^\x00-\x7f]
[\x00-\x7f]+$
[^a-z ]
[\u0100-\uffff]
[^\u0100-\uffff]+
[\u0430-\u044f]
\u017f
\x73
\163
\a
\A
[\a]
\F
\N
\xff
\u00e9
[\x61-\x7a]
(?<=S)\s
(?<=s)\s
(?=S)\w
(?!S)\w
\ude00
\ud83d\ude00\ud83d
\uD83D\uDE00{2}
\u{2}
\x4
\x4g
\x
\xg
\u12
\u123g
[\u12]
[\x4]
\u
\08
\400
\377
\9
\18
\1
\7
[\18]
[\8]
[\400]
[\1]
(a)\10
(a)(b)(c)(d)(e)(f)(g)(h)(i)(j)\10
(a)(b)(c)(d)(e)(f)(g)(h)(i)(j)\11
\2(a)(b)
(a\1)
(a\1*)b
(a\1{2})b
((a)\1)b
(?<n>a\k<n>)
(?<n>a\k<n>+)b
(a)|\1b
(?:(a)|b)\1
(a)\1{2}
\ci
\cA
\cz
[\cI]
[\c1]
[\c_]
[\c]
[\c*]
[\cA-\cZ]
\c1
\c_
\c*
a\c
\q
\P{L}
[\f\n\r\t\v]+
\.
\$
[]|b
[^]+
[\-a]
[a\-z]
[--a]
[a-a]
[\d-a]
[\w-a]
[\d-\w]
[-a]
[a-b-c]
[]a]
[^]a]
[\]]
[\\]
[.]
[*+?]
[a|b]
[(]
[\s\S]
[^\s\S]
[^\d\D]
^a|b$
|a
a??
a+?b
x*
(?=a)+a
(?!a)*a
(?=a){3}a
()*a
(?:)*a
()+a
(){2}a
()\1a
(?=(a))*\1b
(?=(a))+\1
(?=(a))?\1b
(?=(a))\1
(?!(a))\1b
(?<=\1(a))b
(?<=(a)\1)b
(?<=(a))\1
\k<a>(?<a>x)
\k<a>|(?<a>x)
(?<a>.)\k<a>
(?<$>x)(?<_>y)(?<a1>z)
a{2147483648}
a{0}b
a{0,0}b
a{1,99999999999}
a{99999999999,99999999998}
a{2,3}?
a{01,02}
a{1}?
a*?
{a}
{1
{1,
{1,a}
x{1,2,3}
a{ 1}
a{1 }
a{1,2
a{,}
a{1,2}{
a{2,1
a.b
a\sb
a[^]b
\s\S\s
\S\s$
[\u2028\u2029]
\u0085
\bx
\Bx
(?<a\u0062>x)\k<ab>
(?<\u{61}>x)\k<a>
(?<a\u003e)
(?<a\u003ex)
(?<\u0041\u{42}C>x)\k<ABC>
(?<\ud835\udc9c>x)
(?<\u{1d49c}>x)
`.split('\n').filter(Boolean);
// Refused by Node 22 and 24 alike, each for the mistake V8 notices first.
const REFUSED2 = String.raw`
a)*
(?<!x
(?:x
a(?=b
[b-a
a{1}??
a*??
a{2,1}?
[\u0062-\x61]
[\cB-\cA]
[\101-\100]
(?*)
(?+)
(?<=a)+?
(?<a>x)\k<b>(
(?<a>x)\k<b>)
\k<b>(?<a>x
x(?<a>y)\ka
(?<a>x)\k<b>|[z-a]
(?<a>x)(?<b>y)\k<c>
*\k<
(?<a>x)\k<b>*
(?<a>x)\k{2,1}
(?<a>x)[\k]
(?<a>x)[\k<a>]
[\k](?<a>x)
(?<a\u>x)
(?<a\x>x)
(?<a>x)\k<a\u0062>
(?<a\u{110000}>x)
(?<a\u{}>x)
(?<a\u005cb>x)
(?<a\ud835>x)
(?<A>x)\k<a>
(?<1a>x)
(?<a-b>x)
(a\1{2,1})b
`.split('\n').filter(Boolean);
// Group names outside ASCII: which characters may start an identifier of JavaScript and which may go on with it.
const NAMED = [['(?<\u0438\u043c\u044f>x)\\k<\u0438\u043c\u044f>', 'ok'], ['(?<e\u0301>x)', 'ok'], ['(?<\u0301e>x)', 'err'], ['(?<a\u200d>x)', 'ok'], ['(?<\u200da>x)', 'err'], ['(?<a\u200c>x)', 'ok'],
  ['(?<\u309b>x)', 'ok'], ['(?<a\u309b>x)', 'ok'], ['(?<\u037a>x)', 'ok'], ['(?<a\u037a>x)', 'ok'], ['(?<\u2118>x)', 'ok'], ['(?<a\u00b7>x)', 'ok'], ['(?<\u00b7a>x)', 'err'], ['(?<\u0e33>x)', 'ok'], ['(?<a\u0e33>x)', 'ok'],
  ['(?<\uff9e>x)', 'ok'], ['(?<a\uff9e>x)', 'ok'], ['(?<\ufe70>x)', 'ok'], ['(?<a\ufe70>x)', 'ok'], ['(?<\ufdfa>x)', 'ok'], ['(?<a\ufdfa>x)', 'ok'], ['(?<\ufc5e>x)', 'ok'], ['(?<a\u203f>x)', 'ok'], ['(?<\u00aa>x)', 'ok'],
  ['(?<a\u00b2>x)', 'err'], ['(?<\u2160>x)', 'ok'], ['(?<a\u0660>x)', 'ok'], ['(?<\u0660>x)', 'err'], ['(?<\u1885>x)', 'ok'], ['(?<a\u1369>x)', 'ok'], ['(?<\u212e>x)', 'ok'],
  ['(?<\u{1d49c}>x)\\k<\u{1d49c}>', 'ok'], ['(?<' + EMOJI + '>x)', 'err']];
// Every two units that upper or lower case joins in this Node, two to a line, four hundred lines to a file. Asked for
// `^(.)\1$`, the answer tells for each pair whether the two are one letter: the whole table of letter case.
const PAIRS = (() => {
  const pairs = new Set();
  for (let unit = 0x41; unit <= 0xffff; unit++) {
    const one = String.fromCharCode(unit);
    for (const other of [one.toUpperCase(), one.toLowerCase()]) if (other.length === 1 && other !== one) pairs.add(one < other ? one + other : other + one);
  }
  const all = [...pairs];
  return Array.from({ length: Math.ceil(all.length / 400) }, (_, i) => all.slice(i * 400, (i + 1) * 400));
})();
// File names whose letters have no partner in ASCII, and name patterns that tell them apart.
const CASE_NAMES = ['\u017ftra\u00dfe.txt', '\u212a.txt', 'k2.txt', '\u0131.txt', 'I.md', '\u00c9t\u00e9.TXT', '\u1e9e.txt', 'SS.txt', '\u03c2.txt'];
const CASE_GLOBS = ['s*', 'S*', '\u017f*', 'k*', 'K*', '\u212a*', 'i*', '\u0131*', 'I.*', '\u00e9t\u00e9.txt', '\u00c9T\u00c9.*', '*\u00df*', '*ss*', '*\u1e9e*', '\u03c3*', '\u03a3*', '*'];

// Stated here independently of both servers: the name of the decoder for the ANSI code page of this Windows.
function ansiName() {
  const out = execFileSync(system('reg.exe'), ['query', 'HKLM\\SYSTEM\\CurrentControlSet\\Control\\Nls\\CodePage', '/v', 'ACP'], { encoding: 'utf8', windowsHide: true });
  const page = /ACP\s+REG_SZ\s+(\d+)/.exec(out)?.[1];
  if (!page || page === '65001') return undefined;
  try { return new TextDecoder({ 932: 'shift_jis', 936: 'gbk', 949: 'euc-kr', 950: 'big5' }[page] ?? `windows-${page}`).encoding; } catch { return undefined; }
}
// Something both servers write on their own time: read both sides until they agree or the time is up.
async function settled(left, right) {
  for (const until = Date.now() + 4000; ;) {
    const l = await left(), r = await right();
    if ((l.length && isDeepStrictEqual(l, r)) || Date.now() >= until) return [l, r];
    await delay(50);
  }
}

async function plant() {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), 'mcp-conf-'));
  const outside = await fs.mkdtemp(path.join(os.tmpdir(), 'mcp-boundary-'));
  const at = (...parts) => path.join(root, ...parts);
  const f = { root, outside, at };
  const put = async (rel, data) => { await fs.mkdir(path.dirname(at(rel)), { recursive: true }); await fs.writeFile(at(rel), data); };
  f.cleanup = async () => {
    for (const rel of DENIED) { try { everyone(f, rel, '/remove:d', '*S-1-1-0'); } catch { /* Nothing was taken away. */ } }
    for (const dir of [root, outside]) await fs.rm(dir, { recursive: true, force: true, maxRetries: 4 });
  };
  try {
    await put('hay/01.txt', 'first NEEDLE here\nnothing\n  indented needle  \nNEEDLE twice NEEDLE\n');
    await put('hay/02.txt', 'no match in this file\n');
    await put('hay/03.txt', 'Needle with a capital\r\nand a NEEDLE before a carriage return\r\nlone\rreturn NEEDLE\r');
    await put('hay/04.txt', 'the last line has no line feed after NEEDLE');
    await put('hay/Mixed.TXT', '\t needle after white space \u00a0\n');
    await put('hay/no.txt', '');
    await put('hay/secret.txt', `the key ${MARKER} sits before NEEDLE\n`);
    await put('hay/sub/x.txt', 'sub NEEDLE\n'); await put('hay/sub/deep/y.txt', 'deep NEEDLE\n');
    await put('hay/closed/in.txt', 'NEEDLE in a folder\n'); await put('hay/shut.txt', 'NEEDLE in a file\n');
    for (const dir of ['node_modules', '.git', 'dist']) await put(`hay/${dir}/in.txt`, 'NEEDLE in a folder that is not searched\n');
    for (const name of NAMES) await put(`hay/names/${name}`, `NEEDLE in ${name}\n`);
    for (let i = 0; i < 120; i++) await put(`many/${String(i).padStart(3, '0')}.txt`, `NEEDLE ${i} ${'.'.repeat(70)}\n`);
    await put('re/table.txt', TABLE.join('\n') + '\n');
    await put('long/lines.txt', LONG.join('\n'));
    await put('re2/table.txt', TABLE2.join('\n') + '\n');
    for (const [i, pairs] of PAIRS.entries()) await put(`case/pairs/${i}.txt`, pairs.join('\n') + '\n');
    for (const name of CASE_NAMES) await put(`case/names/${name}`, `the case of ${name}\n`);
    const text = `первая NEEDLE строка\r\nвторая ${EMOJI} NEEDLE\n`, mark = { le: [0xff, 0xfe], be: [0xfe, 0xff], utf8: [0xef, 0xbb, 0xbf] };
    const file = (...parts) => Buffer.concat(parts.map(part => Buffer.from(part)));
    await put('enc/utf8.txt', text);
    await put('enc/mark.txt', file(mark.utf8, 'NEEDLE after a mark\n  second NEEDLE\n'));
    await put('enc/le.txt', file(mark.le, wide(codes(text)))); await put('enc/be.txt', file(mark.be, wide(codes(text), true)));
    await put('enc/le-odd.txt', file(mark.le, wide(codes('NEEDLE odd')), [0x41])); await put('enc/be-odd.txt', file(mark.be, wide(codes('NEEDLE odd'), true), [0x41]));
    await put('enc/le-lone.txt', file(mark.le, wide(LONE))); await put('enc/be-lone.txt', file(mark.be, wide(LONE, true)));
    await put('enc/le-twice.txt', file(mark.le, mark.le, wide(codes('NEEDLE after two marks'))));
    await put('enc/be-twice.txt', file(mark.be, mark.be, wide(codes('NEEDLE after two marks'), true)));
    await put('enc/le-only.txt', file(mark.le));
    // Not UTF-8: read in the code page of this Windows, whichever it is. The second line holds every byte above ASCII.
    await put('enc/ansi.txt', file('NEEDLE in the system code page: ', [0xe4, 0xf6, 0xfc, 0x20, 0xc0, 0xe0, 0xff, 0x0d, 0x0a], 'every byte NEEDLE ',
      Array.from({ length: 128 }, (_, i) => 0x80 + i), '\n'));
    await put('enc/nul.bin', 'NEEDLE\0NEEDLE\n');
    await put('enc/empty.txt', '');
    for (const rel of ['.env', '.env.local', '.fixture-settings/.env', 'vault/inner/secret.txt']) await put(rel, PRIVATE);
    await put('.env.example', 'NEEDLE in the sample environment file\n');
    await put('projA/a.txt', 'A NEEDLE\n'); await put('projA/deep/x.txt', 'x');
    await put('audit-ts.jsonl', ''); await put('audit-rust.jsonl', '');
    await fs.mkdir(at('gone'));
    await fs.writeFile(path.join(outside, 'sentinel.txt'), 'OUTSIDE_ONLY NEEDLE');
    // Junctions need no privilege on Windows. Some stay inside, some leave the root, one has lost its target.
    for (const dir of ['', 'hay']) { await fs.symlink(at('projA'), at(dir, 'link-in'), 'junction'); await fs.symlink(outside, at(dir, 'link-out'), 'junction'); }
    await fs.symlink(at('gone'), at('link-gone'), 'junction');
    await fs.rmdir(at('gone'));
  } catch (error) { await f.cleanup(); throw error; }
  return f;
}
const settings = f => ({ PROTECTED_PATHS: [f.at('vault'), f.at('audit-ts.jsonl'), f.at('audit-rust.jsonl')].join(';') });
// What both servers left for the owner: the audit file and the lines the desktop reads, without the time.
async function trails(f, pair) {
  const [seen, mine] = await settled(() => refusals(f.at('audit-ts.jsonl')), () => refusals(f.at('audit-rust.jsonl')));
  assert.deepEqual(mine, seen, 'the audit trails differ');
  const [said, heard] = await settled(async () => spoken(pair.ts.stdout.lines), async () => spoken(pair.rs.output().split(/\r?\n/)));
  assert.deepEqual(heard, said, 'the [AUDIT] lines for the desktop differ');
  return seen;
}

test('R3a-2: file_search answers as TS for names, expressions, encodings, long lines, pages and borders', { timeout: 300000 }, async t => {
  const f = await plant();
  let pair, a, b;
  try {
    pair = await servers(t, f, settings(f));
    a = await connect(pair.ts); b = await connect(pair.rs);
    const c = comparer(), go = c.lane(a, b), { at, root: R } = f;
    const before = await names(R), problems = [];
    // What the test knows about its own tree. Without it, two servers that both find nothing would agree.
    const same = (actual, expected, what) => { if (!isDeepStrictEqual(actual, expected)) problems.push(`${what}: ${JSON.stringify(actual)}`); };
    let n = 0;
    const find = (args, expect = 'ok') => go(`${++n} ${JSON.stringify(args)}`, 'file_search', args, expect);
    const hits = async args => body(await find(args)).results;
    const lines = async (dir, query) => (await hits({ path: dir, query })).map(r => r.line);
    try {
      // G5: what is found and where, in the order the tree is read.
      const all = await hits({ path: 'hay', query: 'NEEDLE' });
      same(all.length, 27, 'matches below hay');
      same(all.find(r => r.path === at('hay', '01.txt') && r.line === 3), { path: at('hay', '01.txt'), line: 3, column: 12, snippet: 'indented needle' }, 'a match after white space');
      same(all.some(r => /node_modules|\.git|dist|link-/.test(r.path)), false, 'a folder that is not searched');
      same((await hits({ path: 'hay', query: 'NEEDLE', case_sensitive: true })).length, 24, 'matches in the same case');
      same((await hits({ path: 'hay' })).length, 25, 'files below hay');
      for (const args of [{ path: 'hay', query: '' }, { path: 'hay', pattern: '' }, { path: 'hay', pattern: '*.txt', query: 'needle', max_results: 2 }, { path: 'hay/names' },
        { path: 'hay\\names', query: 'needle in' }, { path: at('hay'), query: 'NEEDLE$' }, { path: ' hay ', query: '^\\s+\\S' }, { path: 'HAY', query: 'return' },
        { path: 'hay/', pattern: '*.txt' }]) await find(args);
      for (const pattern of GLOBS) { await find({ path: 'hay', pattern }); await find({ path: 'hay/names', pattern, query: 'NEEDLE' }); }
      for (const most of [1, 2, 3, 26, 27, 28, 1000]) {
        const page = body(await find({ path: 'hay', query: 'NEEDLE', max_results: most }));
        same([page.results.length, most === 27 || page.truncated], [Math.min(most, 27), most <= 27], `a page of ${most}`);
      }
      for (const most of [1, 24, 25, 26]) await find({ path: 'hay', max_results: most });
      const many = body(await find({ path: 'many', query: 'NEEDLE \\d+' }));
      same([many.results.length, many.truncated, many.skipped], [100, true, undefined], 'the default page');
      await find({ path: 'many', max_results: 120 }); await find({ path: 'many', pattern: '0?0.txt', query: '\\d+', max_results: 5 });

      // G6: a query is a JavaScript expression without the `u` flag; a few answers are known beforehand.
      for (const query of EXPRESSIONS) await find({ path: 're', query });
      for (const query of ['needle', 'NEEDLE', 'я', 'Я', 'ß', 'k', 's', 'i', 'σ', 'µ', '[a-z]+', '\\bK\\b', '^[A-Z]+$']) await find({ path: 're', query, case_sensitive: true });
      same(await lines('re', '\\bword\\b'), [1], 'a word boundary');
      same(await lines('re', '^foo$'), [4], 'a whole line');
      same(await lines('re', '(?<=pre)NEEDLE'), [7], 'a lookbehind');
      same(await lines('re', '(NEEDLE)\\1'), [8], 'a back reference');
      same(await lines('re', '^.{2} smile'), [9], 'an emoji is two units');
      same(await lines('re', 'foo\\nbar'), [], 'a line feed inside a line');
      same((await lines('re', '(?:)')).length, TABLE.length + 1, 'an empty match on every line');
      same((await hits({ path: 're', query: 'smile' }))[0], { path: at('re', 'table.txt'), line: 9, column: 4, snippet: EMOJI + ' smile' }, 'a column after an emoji');
      for (const query of REFUSED) await find({ path: 're', query }, 'err');
      for (const [query, expect] of [['a'.repeat(513), 'err'], ['a'.repeat(512), 'ok'], [EMOJI.repeat(257), 'err'], [EMOJI.repeat(256), 'ok']]) await find({ path: 're', query }, expect);
      same(body(await find({ path: 're', query: '(', case_sensitive: true }, 'err')).error, 'Invalid search regex: Invalid regular expression: /(/: Unterminated group', 'the words of a refusal');

      // G6: the second table, where the reading of an expression and the meaning of the `i` flag are decided.
      for (const query of [...CASED, ...EXPRESSIONS2]) await find({ path: 're2', query });
      for (const query of [...CASED, 's', 'k', '[a-z]+', '\\W', '[^\\W]', '(.)\\1', '\\x73', '\\a']) await find({ path: 're2', query, case_sensitive: true });
      for (const query of REFUSED2) await find({ path: 're2', query }, 'err');
      for (const [query, expect] of NAMED) await find({ path: 're2', query }, expect);
      same(await lines('re2', '\u017f'), [1, 2], 'a long s is no letter s');
      same(await lines('re2', '(k)\\1'), [1], 'a kelvin sign is no letter k');
      same(await lines('re2', '\\u{2}'), [4], 'an escape that is none');
      same(await lines('re2', '(a)(b)(c)(d)(e)(f)(g)(h)(i)(j)\\10'), [5], 'a reference to the tenth group');
      // The whole table of letter case of this Node: for every pair that case joins, whether the two are one letter.
      for (const [i, pairs] of PAIRS.entries()) {
        const found = await hits({ path: 'case/pairs', pattern: `${i}.txt`, query: '^(.)\\1$', max_results: 1000 });
        same(found.length, pairs.filter(pair => /^(.)\1$/i.test(pair)).length, `pairs of one letter in file ${i}`);
      }
      for (const pattern of CASE_GLOBS) await find({ path: 'case/names', pattern });
      same((await hits({ path: 'case/names', pattern: 's*' })).map(r => path.basename(r.path)), ['SS.txt'], 'a long s in a file name');

      // G7: which bytes are text, and in which encoding.
      const read = {}, expected = {}, ANSI = ansiName() ?? 'utf-8';
      for (const r of await hits({ path: 'enc', query: 'NEEDLE' })) read[`${path.basename(r.path)}:${r.line}`] = r.encoding ?? 'utf-8';
      for (const [name, encoding, count] of [['utf8.txt', 'utf-8', 2], ['mark.txt', 'utf-8', 2], ['le.txt', 'utf-16le', 2], ['be.txt', 'utf-16be', 2], ['le-odd.txt', 'utf-16le', 1],
        ['be-odd.txt', 'utf-16be', 1], ['le-lone.txt', 'utf-16le', 2], ['be-lone.txt', 'utf-16be', 2], ['le-twice.txt', 'utf-16le', 1], ['be-twice.txt', 'utf-16be', 1], ['ansi.txt', ANSI, 2]]) {
        for (let i = 1; i <= count; i++) expected[`${name}:${i}`] = encoding;
      }
      same(read, expected, 'which files are text and in which encoding');
      for (const query of ['NEEDLE$', '^NEEDLE', 'every byte', '[^\\x00-\\x7f]+', '\\ufeff', '\\ufffd', '\\ud83d', '\\ude00', '^$', '.', 'odd.?$', 'x$']) await find({ path: 'enc', query });
      for (const pattern of ['*.txt', '*.bin', 'le*', 'ansi*', '*lone*']) { await find({ path: 'enc', pattern, query: 'needle' }); await find({ path: 'enc', pattern }); }

      // G5: a long line is searched in windows and shown in part.
      const long = await hits({ path: 'long', query: 'NEEDLE' });
      same(long.map(r => r.line), [1, 2, 3, 4, 8, 9, 10, 11, 12, 13], 'matching long lines');
      same(long.slice(0, 3).map(r => r.column), [3994, 3995, 3996], 'a match at the end of a long line');
      same(long[5]?.snippet, EMOJI.repeat(49) + 'yNEEDLE' + EMOJI.repeat(197), 'a piece that starts and ends between pairs');
      same((await hits({ path: 'long', query: 'd{1500}' })).map(r => [r.line, r.column]), [[6, 2501]], 'a match longer than the overlap of two windows');
      for (const query of ['^START', 'END$', '^c', 'c$', 'c', 'NEEDLE$', '^NEEDLE', 'y+NEEDLE', 'z{600}', EMOJI + 'N', '\\s+y', 'b$', '[^b]', 'START|END', '\\u00e9.{2}N']) await find({ path: 'long', query });
      await find({ path: 'long', query: 'needle', case_sensitive: true }); await find({ path: 'long', query: 'NEEDLE', max_results: 4 });

      // G8: server configuration, links and everything outside the root.
      const whole = body(await find({ path: '.', query: 'NEEDLE', max_results: 1000 }));
      same(whole.skipped.map(s => `${path.relative(R, s.path)} ${s.reason}`).sort(),
        ['.env', '.env.local', '.fixture-settings', 'audit-rust.jsonl', 'audit-ts.jsonl', 'link-gone', 'vault'].map(p => p + ' protected'), 'what a search of the whole root leaves out');
      same([whole.skipped_total, whole.truncated], [7, false], 'how much a search of the whole root leaves out');
      same(whole.results.some(r => r.path === at('.env.example')), true, 'the sample environment file is searched');
      same(whole.results.some(r => /OUTSIDE|private|vault|link-/.test(r.path + r.snippet)), false, 'a result from where a search may not go');
      for (const args of [{ path: '.' }, { path: '.', pattern: '*.env*' }, { path: '.', pattern: '.env*', query: 'NEEDLE' }, { path: 'vault' }, { path: 'vault/inner', query: 'NEEDLE' },
        { path: '.env' }, { path: '.env.local', query: 'x' }, { path: '.fixture-settings' }, { path: 'hay/01.txt', query: 'NEEDLE' }, { path: 'hay/01.txt' }, { path: 'missing' },
        { path: 'missing/deeper', query: 'x' }, { path: 'link-in', query: 'A' }, { path: 'link-in' }, { path: 'hay/link-in', query: 'x' }, { path: 'NUL' }]) await find(args);
      for (const p of ['..', '../x', f.outside, path.join(f.outside, 'sentinel.txt'), 'link-out', 'link-out/sentinel.txt', 'hay/link-out', 'link-gone', 'Q:\\', '\\\\?\\' + at('hay')]) {
        await find({ path: p, query: 'OUTSIDE' }, 'err'); await find({ path: p }, 'err');
      }

      // G9: arguments that are not a search.
      for (const args of [{}, undefined, { path: '' }, { path: 5 }, { path: null }, { path: ['hay'] }, { path: 'hay', pattern: 1 }, { path: 'hay', pattern: null }, { path: 'hay', query: 2 },
        { path: 'hay', query: null }, { path: 'hay', query: ['x'] }, { path: 'hay', case_sensitive: 'yes' }, { path: 'hay', case_sensitive: null }, { path: 'hay', max_results: 0 },
        { path: 'hay', max_results: 1001 }, { path: 'hay', max_results: 2.5 }, { path: 'hay', max_results: null }, { path: 'hay', max_results: '5' }, { path: 'hay', max_results: -1 },
        { path: 'hay', max_results: 1e20 }, { path: 7, pattern: 7, query: 7, case_sensitive: 7, max_results: 'x' }, { query: '(' }]) await find(args, 'err');
      await find({ path: 'hay', query: 'NEEDLE', extra: true, max_results: 1000, case_sensitive: false, pattern: '*' });

      // G4: a relative path follows the working folder and falls back to the root, as for the other file tools.
      await go(`${++n} set`, 'workspace_set_cwd', { path: 'hay' }, 'ok');
      same(body(await find({ path: '.', query: 'sub needle' })).root, at('hay'), 'the working folder');
      same(body(await find({ path: 'sub', query: 'NEEDLE' })).root, at('hay', 'sub'), 'a folder below the working folder');
      same(body(await find({ path: 're', query: 'end' })).root, at('re'), 'a folder that is only below the root');
      await find({ path: '..', pattern: '*.example' });
      await find({ path: '../..' }, 'err'); await find({ path: 'sub', query: '(' }, 'err'); await find({ path: 'sub', max_results: 0 }, 'err');
      same(body(await go(`${++n} cwd`, 'workspace_get_cwd', {}, 'ok')).cwd, at('hay'), 'the working folder after refused searches');
      await go(`${++n} set`, 'workspace_set_cwd', { path: R }, 'ok');

      // G8: a configured credential does not leave, in a snippet or in the words of a refusal; the audit trail hides more.
      same((await hits({ path: 'hay', pattern: 'secret.txt', query: 'key' }))[0]?.snippet, 'the key [REDACTED] sits before NEEDLE', 'a credential in a file');
      await find({ path: 'hay', query: MARKER }); await find({ path: 'hay', query: MARKER + '(' }, 'err');
      for (const query of ['password=hunter2', 'token: abc123', 'Authorization: Bearer abc.def', 'x-api-key = 12345', "secret='s3cr3t' and more"]) await find({ path: 'hay', query });
      for (const pattern of ['secret=*.txt', 'api_key:*', 'pwd=?']) await find({ path: 'hay', pattern });
    } finally {
      const trouble = await c.finish().then(() => null, error => error.message);
      if (process.env.R3A_DUMP) {
        // For whoever reads a failed run: which calls the oracle answered unexpectedly and which answers differ.
        const odd = c.log.filter(e => kind(e.ts) !== e.expect).map(e => e.id), apart = c.log.filter(e => !isDeepStrictEqual(e.rust, e.ts)).map(e => e.id);
        await fs.writeFile(process.env.R3A_DUMP + '.notes.json', JSON.stringify({ problems, oracle: odd, calls: c.log.length, differ: apart.length, first: apart.slice(0, 60) }, null, 1));
      }
      assert.deepEqual({ problems, trouble }, { problems: [], trouble: null });
    }
    // G1: exactly the implemented tools, described as the locked contract describes them, in the TS order.
    assert.deepEqual((await a.listTools()).tools.map(x => x.name).filter(name => NATIVE_TOOLS.includes(name)), NATIVE_TOOLS);
    assert.deepEqual((await b.listTools()).tools.map(x => x.name), NATIVE_TOOLS);
    assert.deepEqual(await toolContract(b), nativeCatalog(true));
    assert.ok(!/fixture-marker|OUTSIDE_ONLY|private fixture phrase/.test(JSON.stringify(c.log.map(e => [e.ts, e.rust]))), 'an answer carries what it may not');
    assert.deepEqual(await names(R), before, 'the calls changed the tree');
    const seen = await trails(f, pair);
    assert.ok(seen.some(r => r.action === 'file_search' && r.query === '[REDACTED]'), 'TS recorded no search for the credential');
    assert.ok(seen.some(r => r.action === 'protected_denied' && r.tool === 'file_search' && r.path === at('vault')), 'TS recorded no search that met server configuration');
  } finally {
    await Promise.allSettled([a?.close(), b?.close()]);
    await pair?.ts.stop(); await stopNative(pair?.rs); await f.cleanup();
  }
});

test('R3a-2: what file_search could not search is reported as TS reports it', { timeout: 120000 }, async t => {
  const f = await plant();
  let pair, a, b;
  try {
    // Reading is taken away from one folder and one file for everyone, the account of this test included.
    for (const rel of DENIED) everyone(f, rel, '/deny', '*S-1-1-0:(RD)');
    pair = await servers(t, f, { ...settings(f), MAX_FILE_BYTES: '64' });
    a = await connect(pair.ts); b = await connect(pair.rs);
    const c = comparer(), go = c.lane(a, b);
    let n = 0, seen, many;
    const find = (args, expect = 'ok') => go(`${++n} ${JSON.stringify(args)}`, 'file_search', args, expect);
    try {
      seen = body(await find({ path: 'hay', query: 'NEEDLE', max_results: 1000 }));
      many = body(await find({ path: 'many', query: 'NEEDLE' }));
      for (const args of [{ path: 'hay' }, { path: 'hay/closed' }, { path: 'hay/closed', query: 'x' }, { path: 'hay', pattern: 'shut*', query: 'NEEDLE' }, { path: 'hay', pattern: '0*', query: 'needle' },
        { path: 'many', query: 'NEEDLE', max_results: 1 }, { path: 'many' }, { path: 'long', query: 'NEEDLE' }, { path: '.', query: 'NEEDLE', max_results: 1000 }]) await find(args);
    } finally { await c.finish(); }
    const why = Object.fromEntries(seen.skipped.map(s => [path.relative(f.root, s.path), s.reason]));
    assert.equal(why[path.join('hay', 'closed')], 'unreadable directory (EPERM)');
    assert.equal(why[path.join('hay', 'shut.txt')], 'unreadable (EPERM)');
    assert.equal(why[path.join('hay', '01.txt')], 'larger than MAX_FILE_BYTES (66 > 64 bytes)');
    assert.ok(!seen.results.some(r => /closed|shut|01\.txt/.test(r.path)), 'a file that was not searched has a match');
    // Only the first fifty are named; all of them are counted.
    assert.deepEqual([many.results.length, many.skipped.length, many.skipped_total], [0, 50, 120]);
    await trails(f, pair);
  } finally {
    await Promise.allSettled([a?.close(), b?.close()]);
    await pair?.ts.stop(); await stopNative(pair?.rs); await f.cleanup();
  }
});

test('R3a-2: file_search can be switched off, and the monitor names it without what was asked', { timeout: 60000 }, async t => {
  const f = await plant();
  let off, on, s, first, second, client;
  try {
    off = await start(t, { root: f.root, env: { DISABLED_TOOLS: 'file_search, workspace_set_cwd;file_search_extra' } });
    first = await connect(off);
    assert.deepEqual((await first.listTools()).tools.map(x => x.name), NATIVE_TOOLS.filter(name => !['file_search', 'workspace_set_cwd'].includes(name)));
    assert.equal(kind(await ask(first, 'file_search', { path: '.' })), 'throw', 'file_search is switched off');
    // A longer name that only starts the same switches nothing off.
    on = await start(t, { root: f.root, env: { DISABLED_TOOLS: 'file_search_extra' } });
    second = await connect(on);
    assert.deepEqual((await second.listTools()).tools.map(x => x.name), NATIVE_TOOLS);
    assert.equal(body(await ask(second, 'file_search', { path: 'hay/sub', query: 'NEEDLE' })).results.length, 2);
    s = await start(t, { root: f.root, env: { BASIC_AUTH_PASSWORD: MARKER } });
    const frames = () => s.events().filter(e => e.type === 'monitor:snapshot').map(e => e.snapshot);
    s.child.stdin.write(JSON.stringify({ type: 'monitor:set', enabled: true }) + '\n');
    client = await connect(s);
    assert.ok(body(await ask(client, 'file_search', { path: 'hay', pattern: '*.txt', query: 'NEEDLE' })).results.length > 0);
    assert.equal(kind(await ask(client, 'file_search', { path: 'hay', query: 'sits before (' })), 'err');
    const counted = () => new Set(frames().flatMap(x => x.operations).map(o => o.operation));
    for (const until = Date.now() + 6000; !counted().has('file_search');) {
      assert.ok(Date.now() < until, `the monitor did not report file_search: it saw ${[...counted()]}`);
      await delay(50);
    }
    assert.equal(frames().at(-1).lastActivity.operation, 'file_search');
    const wire = JSON.stringify(frames());
    for (const detail of [s.key, path.basename(f.root), 'hay', 'NEEDLE', '*.txt', 'sits before', 'fixture-marker']) {
      assert.equal(wire.includes(detail), false, 'a monitor snapshot carries request details');
    }
  } finally {
    await Promise.allSettled([first?.close(), second?.close(), client?.close()]);
    await stopNative(off); await stopNative(on); await stopNative(s); await f.cleanup();
  }
});
