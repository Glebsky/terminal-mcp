// What V8 answers for a list of expressions, recorded as test data for the Rust core
// (crates/core/tests/v8-answers.txt). The Rust port reads an expression itself, the way V8 does, and
// this list holds it to the answers of V8 where the two could part: letter case, escapes, classes,
// group names, numbers and the order in which mistakes are noticed.
// Run with the Node of the reference:  node tests/rust/v8-answers.mjs
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const R = String.raw;
const FACE = '\u{1f600}', SCRIPT_A = '\u{1d49c}';
// [query, text]: asked without regard to case, as file_search asks by default. A third member `true` asks for the exact case.
const CASES = [
  // The `i` flag without the `u` flag: two units are one letter when their upper case is the same single unit,
  // and nothing outside ASCII is an ASCII letter.
  ['s', 'S'], ['S', 's'], ['s', '\u017f'], ['\u017f', 's'], ['\u017f', 'S'], ['\u017f', '\u017f'],
  ['k', '\u212a'], ['\u212a', 'k'], ['\u212a', 'K'], ['\u212a', '\u212a'], ['[k]', '\u212a'], ['[\u212a]', 'k'], ['[\u212a]', '\u212a'],
  ['i', '\u0131'], ['\u0131', 'I'], ['\u0130', 'i'], ['i', '\u0130'], ['\u0131', '\u0131'],
  ['\u00df', '\u1e9e'], ['\u1e9e', '\u00df'], ['\u00df', 'SS'], ['ss', '\u00df'],
  ['\u03c3', '\u03c2'], ['\u03a3', '\u03c2'], ['\u00b5', '\u03bc'], ['\u00b5', '\u039c'], ['\u01c6', '\u01c5'], ['\u01c4', '\u01c6'],
  ['\u1f80', '\u1f88'], ['\u1f80', '\u1f80'], ['\u0390', '\u1fd3'], ['\u1c80', '\u0432'], ['\u0432', '\u1c80'], ['\u10d0', '\u1c90'], ['\u0345', '\u03b9'], ['\u1fbe', '\u03b9'], ['\u03b9', '\u0399'],
  ['\u2126', '\u03c9'], ['\u03c9', '\u03a9'], ['\u212b', '\u00e5'], ['\u03f4', '\u03b8'], ['\u1e9b', '\u1e61'], ['\u0149', '\u0149'], ['\ufb00', 'FF'], ['\u00ff', '\u0178'], ['\u044f', '\u042f'],
  ['[a-z]', '\u017f'], ['[a-z]', '\u212a'], ['[a-z]', 'Q'], ['[A-Z]', 'q'], [R`\w`, '\u017f'], [R`\w`, '\u212a'], [R`\W`, 's'], [R`\W`, '\u017f'], [R`[\W]`, 'S'], [R`[\W]`, '\u212a'], [R`[\W_]`, '\u017f'],
  [R`[^\W]`, 's'], [R`[^\W]`, '\u017f'], [R`[^\w]`, '\u212a'], [R`[^\w]`, 'k'], [R`[\D]`, '5'], [R`[\D]`, 'd'], [R`[\S]`, ' '], [R`[\S]`, 's'], [R`[\w]`, '\u017f'], [R`[\d]`, '\u0661'],
  [R`[^\x00-\x7f]`, 's'], [R`[^\x00-\x7f]`, '\u017f'], [R`[\x00-\x7f]`, '\u017f'], [R`[\x00-\x7f]`, '\u212a'], ['[^a-z ]', 'long \u017f s S'],
  ['[\u00e0-\u00fe]', '\u00c0'], ['[\u00c0-\u00de]', '\u00e0'], ['[\u00e0-\u00fe]', '\u00f7'], ['[\u00e0-\u00fe]', '\u00d7'], ['[\u00c0-\u00de]', '\u00f7'], ['[\u00c0-\u00de]', '\u00d7'],
  [R`[\u0100-\uffff]`, '\u00ff'], [R`[\u0100-\uffff]`, '\u00b5'], [R`[\u0100-\uffff]`, '\u00e5'], [R`[^\u0100-\uffff]`, '\u00ff'], [R`[\u0430-\u044f]`, '\u1c80'], [R`[\u0410-\u042f]`, '\u1c80'], [R`[^\u0410-\u042f]`, '\u044f'],
  [R`(s)\1`, 'sS'], [R`(s)\1`, 's\u017f'], [R`(k)\1`, 'k\u212a'], ['(\u044f)\\1', '\u044f\u042f'], [R`(.)\1`, '\u01c5\u01c6'], [R`(.)\1`, '\u00b5\u03bc'], [R`(.)\1`, '\u1f80\u1f88'], [R`(.)\1`, 'I\u0131'],
  [R`\u017f`, 's'], [R`\x73`, 'S'], [R`\163`, 'S'], [R`\a`, 'A'], [R`\A`, 'a'], [R`[\a]`, 'A'], [R`\F`, 'f'], [R`\N`, 'n'], [R`\xff`, '\u0178'], [R`\u00e9`, '\u00c9'], [R`[\x61-\x7a]`, 'Q'],
  ['(?<=S)x', '\u017fx'], ['(?<=s)x', 'Sx'], [R`(?=S)\w`, 's'], [R`(?!S)\w`, 's'],
  ['s', '\u017f', true], ['s', 'S', true], ['[a-z]', 'A', true], [R`\x41`, 'a', true], [R`(a)\1`, 'aA', true], ['\u044f', '\u042f', true], [R`\W`, '\u017f', true], [R`[^\W]`, 'S', true],

  // A character written with a backslash. Without the `u` flag an escape is one unit, and what is no escape is the letter itself.
  [R`\ud83d\ude00`, 'x' + FACE], [R`\ud83d`, FACE], [R`\ude00`, FACE], [R`\u{1F600}`, 'u{1F600}'], [R`\u{1F600}`, FACE], [R`\u{2}`, 'uu'], [R`\u{2}`, 'u{2}'],
  [R`\uD83D\uDE00{2}`, FACE + '\ude00'], [FACE + '{2}', FACE + FACE], [FACE + '{2}', FACE + '\ude00'], [FACE, 'a' + FACE], [FACE + '+', FACE + FACE],
  ['[' + FACE + ']', 'x' + FACE], ['[^' + FACE + ']', FACE + 'x'], ['[' + FACE + '-\u{1f601}]', 'x'], ['[' + FACE + '-\ue000]', '\ude01'], ['[\ue000-' + FACE + ']', 'x'],
  [R`\x4`, 'x4'], [R`\x4g`, 'X4G'], [R`\x`, 'X'], [R`\xg`, 'xG'], [R`\u12`, 'u12'], [R`\u123g`, 'U123G'], [R`[\u12]`, '2'], [R`[\x4]`, 'x'], [R`\u`, 'U'],
  [R`\0`, 'a\0'], [R`\00`, '\0'], [R`\012`, 'a\n'], [R`\08`, '\x008'], [R`\400`, ' 0'], [R`\377`, '\u00ff'], [R`\8`, '8'], [R`\9`, '9'], [R`\18`, '\x018'], [R`\1`, '\x01'], [R`\7`, '\x07'],
  [R`[\18]`, '8'], [R`[\8]`, '8'], [R`[\400]`, '0'], [R`[\0]`, '\0'], [R`[\012]`, '\n'], [R`[\1]`, '\x01'],
  [R`(a)\1`, 'aa'], [R`(a)\2`, 'a\x02'], [R`(a)\10`, 'a\x08'], [R`(a)(b)(c)(d)(e)(f)(g)(h)(i)(j)\10`, 'abcdefghijj'], [R`(a)(b)(c)(d)(e)(f)(g)(h)(i)(j)\11`, 'abcdefghij\t'],
  [R`\1(a)`, 'a'], [R`\2(a)(b)`, 'ab'], [R`(a\1)`, 'a'], [R`(a\1)`, 'aa'], [R`(a\1*)b`, 'ab'], [R`(a\1{2})b`, 'ab'], [R`(a\1{2,1})b`, 'ab'], [R`((a)\1)b`, 'ab'], [R`(?<n>a\k<n>)`, 'a'], [R`(?<n>a\k<n>+)b`, 'ab'],
  [R`(a)|\1b`, 'b'], [R`(?:(a)|b)\1`, 'b'], [R`(a)\1{2}`, 'aaa'], [R`(a)\1{2}`, 'aa'],
  [R`\cI`, '\t'], [R`\ci`, '\t'], [R`\cA`, '\x01'], [R`\cz`, '\x1a'], [R`[\cI]`, '\t'], [R`[\c1]`, '\x11'], [R`[\c_]`, '\x1f'], [R`[\c]`, '\\'], [R`[\c]`, 'C'], [R`[\c*]`, '*'], [R`[\cA-\cZ]`, '\x1a'],
  [R`\c`, '\\c'], [R`\c`, '\\C'], [R`\c1`, '\\c1'], [R`\c1`, '\x11'], [R`\c_`, '\\c_'], [R`\c*`, '\\'], [R`\c*`, '\\cc'], [R`a\c`, 'a\\c'],
  [R`\/`, '/'], [R`\-`, '-'], [R`\q`, 'Q'], [R`\_`, '_'], [R`\ `, ' '], [R`\p{L}`, 'P{L}'], [R`\P{L}`, 'p{l}'], [R`\f\n\r\t\v`, '\f\n\r\t\v'], [R`[\f\n\r\t\v]+`, 'a\f\n\r\t\vb'], [R`\.`, 'a.'], [R`\$`, 'a$'],

  // Classes.
  ['[]', 'a'], ['[^]', 'a'], ['[^]', '\n'], ['[]|b', 'b'], ['[^]+', 'ab'], [R`[\b]`, '\b'], [R`[\-a]`, '-'], [R`[a\-z]`, 'b'], [R`[a\-z]`, '-'], ['[--a]', '.'], ['[--a]', 'b'], ['[a-a]', 'a'],
  [R`[a-\d]`, '-'], [R`[\d-a]`, '-'], [R`[\w-a]`, '-'], [R`[\d-\w]`, '-'], [R`[a-\d]`, 'b'], [R`[a-\d]`, '7'], ['[a-]', '-'], ['[-a]', '-'], ['[a-b-c]', '-'], ['[a-b-c]', 'c'], ['[]a]', 'a]'], ['[^]a]', 'ba]'],
  [R`[\]]`, ']'], [R`[\\]`, '\\'], ['[.]', 'a'], ['[*+?]', '+'], ['[a|b]', '|'], ['[(]', '('], [R`[^\n]`, '\n'], [R`[\s\S]`, '\n'], [R`[\d\D]`, 'x'], [R`[^\s\S]`, 'x'], [R`[^\d\D]`, 'x'], ['[\0-\uffff]', FACE], ['[^\0-\uffff]', FACE],
  [R`[\k]`, 'K'], [R`(?<a>x)[\k]`, 'xk'], [R`(?<a>x)[\k<a>]`, 'xk'], [R`[\k](?<a>x)`, 'kx'],

  // Terms, groups and what repeats them.
  ['^a|b$', 'xb'], ['a|', 'x'], ['|a', 'a'], ['()', 'x'], ['(?:)', ''], ['a??', 'a'], ['a+?b', 'aab'], ['x*', 'a'], [R`\b`, ''], [R`\B`, ''], [R`\b`, 'a'], ['$', 'ab'], ['^', 'ab'], ['a$b', 'a$b'], ['a^b', 'a^b'],
  ['(?=a)*b', 'b'], ['(?=a)+a', 'a'], ['(?=a)+a', 'b'], ['(?!a)*a', 'a'], ['(?=a){3}a', 'a'], ['()*a', 'a'], ['(?:)*a', 'a'], ['()+a', 'a'], ['(){2}a', 'a'], [R`()\1a`, 'a'],
  [R`(?=(a))*\1b`, 'b'], [R`(?=(a))+\1`, 'a'], [R`(?=(a))?\1b`, 'ab'], [R`(?=(a))\1`, 'a'], [R`(?!(a))\1b`, 'b'],
  ['(?<=a)b', 'ab'], ['(?<!a)b', 'ab'], [R`(?<=\1(a))b`, 'aab'], [R`(?<=(a)\1)b`, 'aab'], [R`(?<=(a))\1`, 'aa'],
  [R`\k`, 'K'], [R`\k<a>`, 'K<A>'], [R`\k<a>(?<a>x)`, 'x'], [R`(?<a>x)\k<a>`, 'xx'], [R`\k<a>|(?<a>x)`, 'x'], ['(?<a>.)\\k<a>', 'xx'], ['(?<$>x)(?<_>y)(?<a1>z)', 'xyz'],
  ['a{2147483648}', 'aa'], ['a{0}b', 'b'], ['a{0,0}b', 'ab'], ['a{1,99999999999}', 'a'], ['a{99999999999,99999999998}', 'a'], ['a{2,}', 'aa'], ['a{2,3}?', 'aaa'], ['a{01,02}', 'aa'], ['a{1}?', 'a'], ['a*?', 'a'],
  ['{', '{'], ['a{', 'a{'], ['{a}', '{a}'], ['{1', '{1'], ['{1,', '{1,'], ['{1,a}', '{1,a}'], ['x{1,2,3}', 'x{1,2,3}'], ['a{ 1}', 'a{ 1}'], ['a{1 }', 'a{1 }'], ['a{1,2', 'a{1,2'], ['a{,}', 'a{,}'], ['a{,2}', 'a{,2}'],
  ['a{1,2}{', 'a{'], ['}', '}'], [']', ']'], ['a{2,1', 'a{2,1'],
  ['.', '\u2028'], ['.', '\u2029'], ['.', '\r'], ['.', '\n'], ['a.b', 'a\u2028b'], [R`a\sb`, 'a\u2028b'], [R`\s`, '\ufeff'], [R`\s`, '\u180e'], [R`\s`, '\u200b'], [R`\s`, '\u3000'], [R`\s`, '\u0085'], [R`\S`, '\u00a0'],
  [R`\w`, '_'], [R`\d`, '\u0661'], [R`\bx`, '\u00e9x'], [R`\Bx`, '\u00e9x'], [R`\Bx`, '_x'], [R`\bk`, '\u212ak'],

  // Group names: an identifier of JavaScript, which may spell a character out.
  [R`(?<a\u0062>x)\k<ab>`, 'xx'], [R`(?<\u{61}>x)\k<a>`, 'xx'], [R`(?<a\u>x)`, 'x'], [R`(?<a\x>x)`, 'x'], ['(?<' + SCRIPT_A + '>x)', 'x'], ['(?<' + FACE + '>x)', 'x'], [R`(?<a>x)\k<a\u0062>`, 'x'],
  [R`(?<\ud835\udc9c>x)\k<` + SCRIPT_A + '>', 'xx'], [R`(?<\u{1d49c}>x)\k<` + SCRIPT_A + '>', 'xx'], [R`(?<a\u{110000}>x)`, 'x'], [R`(?<a\u{}>x)`, 'x'], [R`(?<a\u003e)`, ''], [R`(?<a\u003ex)`, 'x'], [R`(?<a\u005cb>x)`, 'x'],
  [R`(?<a\ud835>x)`, 'x'], [R`(?<\u0041\u{42}C>x)\k<ABC>`, 'xx'], [R`(?<A>x)\k<a>`, 'xx'], [R`(?<a>x)\k<A>`, 'xx'],
  ['(?<1a>x)', 'x'], ['(?<a-b>x)', 'x'], ['(?<>x)', 'x'], ['(?<a b>x)', 'x'], ['(?<a', ''], ['(?<', ''],
  ['(?<\u0438\u043c\u044f>x)\\k<\u0438\u043c\u044f>', 'xx'], ['(?<e\u0301>x)', 'x'], ['(?<\u0301e>x)', 'x'], ['(?<a\u200d>x)', 'x'], ['(?<\u200da>x)', 'x'], ['(?<a\u200c>x)', 'x'],
  ['(?<\u309b>x)', 'x'], ['(?<a\u309b>x)', 'x'], ['(?<\u037a>x)', 'x'], ['(?<a\u037a>x)', 'x'], ['(?<\u2118>x)', 'x'], ['(?<a\u00b7>x)', 'x'], ['(?<\u00b7a>x)', 'x'],
  ['(?<\u0e33>x)', 'x'], ['(?<a\u0e33>x)', 'x'], ['(?<\uff9e>x)', 'x'], ['(?<a\uff9e>x)', 'x'], ['(?<\ufe70>x)', 'x'], ['(?<a\ufe70>x)', 'x'], ['(?<\ufdfa>x)', 'x'], ['(?<a\ufdfa>x)', 'x'], ['(?<\ufc5e>x)', 'x'],
  ['(?<a\u203f>x)', 'x'], ['(?<\u00aa>x)', 'x'], ['(?<a\u00b2>x)', 'x'], ['(?<\u2160>x)', 'x'], ['(?<a\u0660>x)', 'x'], ['(?<\u0660>x)', 'x'], ['(?<\u1885>x)', 'x'], ['(?<a\u1369>x)', 'x'], ['(?<\u212e>x)', 'x'],

  // What V8 refuses, and which mistake it notices first.
  ['(', ''], [')', ''], ['a)*', ''], ['((a)', ''], ['(?:', ''], ['(?=', ''], ['(?<=', ''], ['(?<!x', ''], ['(?:x', ''], ['a(?=b', ''], ['a)b(', ''], ['[a', ''], ['[a-', ''], ['[b-a', ''], [R`[\]`, ''], ['[\\', ''], ['\\', ''], ['a\\', ''],
  ['*', ''], ['a**', ''], ['a|*', ''], ['(*)', ''], ['^*', ''], ['$+', ''], [R`\b+`, ''], [R`\B?`, ''], [R`\b{2}`, ''], ['^{2}', ''], ['{1}', ''], ['{2,1}', ''], ['a{1}{2}', ''], ['a{2}+', ''], ['a*+', ''], ['a{1}??', ''], ['a*??', ''],
  ['a{2,1}', ''], ['a{2,1}?', ''], ['a{99999999999,1}', ''], ['(?<=a){2,1}', ''], ['(?=a){2,1}', ''], ['[z-a]', ''], [R`[\x7a-\x61]`, ''], [R`[\u0062-\x61]`, ''], [R`[\cB-\cA]`, ''], [R`[\101-\100]`, ''],
  ['(?', ''], ['(?a)', ''], ['(?*)', ''], ['(?+)', ''], ['(?<=a)*', ''], ['(?<!a)+', ''], ['(?<=a)?', ''], ['(?<=a){2}', ''], ['(?<=a)*?', ''], ['(?<=a)+?', ''],
  ['(?<a>x)(?<a>y)', 'xy'], ['(?<a>x)(?<a>y', ''], ['(?<a>x)(?<a>*)', ''], ['(?<a>x)(?<a>y)[', ''], ['(?<a>x)(?<a>[)', ''], ['(?<a>(?<a>x))', ''], ['*(?<a>x)(?<a>y)', ''], ['(?<a>x)(?<a>y)*', ''],
  [R`(?<a>x)\k`, ''], [R`(?<a>x)\k<`, ''], [R`(?<a>x)\k<a`, ''], [R`(?<a>x)\k<1>`, ''], [R`(?<a>x)\k<b>`, ''], [R`\k<b>(?<a>x)`, ''], [R`\k<b>(?<a>x`, ''], [R`(?<a>x)\k<b>(`, ''], [R`(?<a>x)\k<b>)`, ''], [R`(?<a>x)\k<a>)`, ''],
  [R`x(?<a>y)\ka`, ''], [R`(?<a>x)\k<b>|[z-a]`, ''], [R`(?<a>x)(?<b>y)\k<c>`, ''], [R`*\k<`, ''], [R`(?<a>x)\k<b>*`, ''], [R`(?<a>x)\k{2,1}`, ''],
  // Newer V8 reads these two kinds of group; the Node of the reference does not.
  ['(?i:a)', 'A'], ['(?-i:a)', 'a'], ['(?i)a', 'a'], ['(?<a>x)|(?<a>y)', 'y'],
];

// A unit that is not printable ASCII, and the per cent sign itself, as %XXXX.
const field = text => Array.from({ length: text.length }, (_, i) => text.charCodeAt(i))
  .map(unit => (unit < 0x20 || unit > 0x7e || unit === 0x25 ? '%' + unit.toString(16).toUpperCase().padStart(4, '0') : String.fromCharCode(unit))).join('');
const answer = (query, text, exact) => {
  try {
    const found = new RegExp(query, exact ? '' : 'i').exec(text);
    return found ? String(found.index) : '-';
  } catch (error) {
    return '!' + error.message.slice(error.message.lastIndexOf(': ') + 2);
  }
};
const lines = CASES.map(([query, text, exact = false]) => [exact ? '-' : 'i', field(query), field(text), answer(query, text, exact)].join('\t'));
const v = process.versions;
const head = [
  `# What V8 ${v.v8} (Node ${v.node}, ICU ${v.icu}, Unicode ${v.unicode}) answers. A line is: flags, query, text, and the index of the first match,`,
  '# "-" for no match, or "!" and the reason of a refusal. A unit that is not printable ASCII is written %XXXX.',
  '# Written by tests/rust/v8-answers.mjs: change the list there and run it again, not this file.',
];
const target = path.join(path.dirname(fileURLToPath(import.meta.url)), '..', '..', 'crates', 'core', 'tests', 'v8-answers.txt');
fs.mkdirSync(path.dirname(target), { recursive: true });
fs.writeFileSync(target, [...head, ...lines].join('\n') + '\n');
console.log(`${lines.length} answers written to ${target}`);
