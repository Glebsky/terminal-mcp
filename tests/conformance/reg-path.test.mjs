// SPEC-006 FR-3.5 and FR-3.6 (criteria AC6, AC7): the server asks Windows for the ANSI code page only
// through %SystemRoot%\System32\reg.exe. A bare "reg" is looked up in the working folder first, then
// in PATH, so a reg.exe that a client wrote into FILES_ROOT would be run instead of the system one.
//
// The planted program is harmless: a link to (or copy of) this node.exe named reg.exe plus a script
// named "query" in the working folder, so `reg query HKLM\... /v ACP` becomes `node query ...`.
// It leaves a marker file next to the script and names a code page that is not the real one.
import test from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { connect } from './_client.mjs';
import { call, external } from './_fixture.mjs';
import { startServer, tempDir } from './_server.mjs';

const REG_ARGS = ['query', 'HKLM\\SYSTEM\\CurrentControlSet\\Control\\Nls\\CodePage', '/v', 'ACP'];
const TEXT_JS = fileURLToPath(new URL('../../dist/utils/text.js', import.meta.url));
const MARKER = 'planted-reg-ran.txt';
// "Привет" in windows-1251: not valid UTF-8, and every single-byte ANSI page reads it differently.
const BYTES = Buffer.from([0xcf, 0xf0, 0xe8, 0xe2, 0xe5, 0xf2]);
const PATH_KEY = Object.keys(process.env).find(k => k.toLowerCase() === 'path') ?? 'Path';

// Stated here independently of the server, and only through the full path.
function realPage() {
  const root = process.env.SystemRoot ?? '';
  assert.match(root, /^[A-Za-z]:[\\/]/, 'This test needs the usual SystemRoot of Windows');
  const out = execFileSync(path.win32.join(root, 'System32', 'reg.exe'), REG_ARGS, { encoding: 'utf8', windowsHide: true });
  const page = /ACP\s+REG_SZ\s+(\d+)/.exec(out)?.[1];
  assert.ok(page, 'The system reg.exe did not name the ANSI code page');
  return page;
}
// What the server must answer for BYTES on this Windows: the decoder name (absent for UTF-8) and the text.
function expectedFor(page) {
  let decoder;
  if (page !== '65001') {
    try { decoder = new TextDecoder({ 932: 'shift_jis', 936: 'gbk', 949: 'euc-kr', 950: 'big5' }[page] ?? `windows-${page}`); } catch { /* as the server: UTF-8 */ }
  }
  return decoder ? { encoding: decoder.encoding, text: decoder.decode(BYTES) } : { encoding: undefined, text: BYTES.toString('utf8') };
}

// scriptDir is the working folder of whoever starts "reg"; exes are the planted program files.
function plant(scriptDir, fakePage, exes) {
  // The temp folder has no package.json above it, so the extensionless script is CommonJS.
  fs.writeFileSync(path.join(scriptDir, 'query'), [
    `require('node:fs').writeFileSync(require('node:path').join(__dirname, ${JSON.stringify(MARKER)}), process.argv.slice(2).join(' '));`,
    `process.stdout.write('\\r\\n    ACP    REG_SZ    ${fakePage}\\r\\n\\r\\n');`, ''].join('\n'));
  let first;
  for (const exe of exes) {
    fs.mkdirSync(path.dirname(exe), { recursive: true });
    if (first) fs.linkSync(first, exe);
    else { try { fs.linkSync(process.execPath, exe); } catch { fs.copyFileSync(process.execPath, exe); } first = exe; }
  }
  return path.join(scriptDir, MARKER);
}
function fixture(t) {
  const dir = tempDir();
  t.after(() => fs.rmSync(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 }));
  return dir;
}
const ran = marker => fs.existsSync(marker);

// The trap itself must work, or the cases below prove nothing: start "reg" by its bare name exactly
// as the server did before the fix and see the planted program run.
function controlBareName(cwd, marker, fakePage, env = process.env) {
  fs.writeFileSync(path.join(cwd, 'control.cjs'),
    `process.stdout.write(require('node:child_process').execFileSync('reg', ${JSON.stringify(REG_ARGS)}, { encoding: 'utf8', windowsHide: true }));\n`);
  const run = spawnSync(process.execPath, ['control.cjs'], { cwd, env, encoding: 'utf8', windowsHide: true, timeout: 60000 });
  assert.equal(run.status, 0, 'The control process failed');
  assert.deepEqual({ plantedRan: ran(marker), page: /ACP\s+REG_SZ\s+(\d+)/.exec(run.stdout)?.[1] }, { plantedRan: true, page: fakePage },
    'Control: a bare "reg" must reach the planted program here');
  fs.rmSync(marker);
  assert.equal(ran(marker), false);
}

async function search(root, env) {
  const token = `NEEDLE-${randomUUID()}`;
  fs.mkdirSync(path.join(root, 'data'));
  fs.writeFileSync(path.join(root, 'data', 'ansi.txt'), Buffer.concat([BYTES, Buffer.from(` ${token}\r\n`)]));
  const srv = await startServer({ root, env });
  let client;
  try {
    client = await connect(srv);
    // Only the data folder is searched: the planted program file itself is not a search subject.
    const found = await call(client, 'file_search', { path: 'data', query: token });
    assert.equal(found.results.length, 1, 'Exactly one match is expected');
    return { token, hit: found.results[0] };
  } finally {
    try { await client?.close(); } finally { await srv.stop(); }
  }
}

// The message names what was observed, and a passed case records it as a diagnostic:
// scripts/test-annotations.mjs shows both on the GitHub Actions run page.
function verdict(t, label, observed, required) {
  assert.deepEqual(observed, required, `${label}: observed ${JSON.stringify(observed)}, required ${JSON.stringify(required)}`);
  t.diagnostic(`evidence: ${label}: ${JSON.stringify(observed)}`);
}

test('reg.exe is started only from %SystemRoot%\\System32 (SPEC-006 FR-3.5, FR-3.6)',
  { skip: process.platform !== 'win32' || external }, async t => {
    const page = realPage(), fakePage = page === '1251' ? '1252' : '1251', expected = expectedFor(page);
    const answer = (hit, marker, token) => ({ plantedRan: ran(marker), file: path.basename(hit.path), encoding: hit.encoding, snippet: hit.snippet.replace(token, 'NEEDLE') });
    const wanted = { plantedRan: false, file: 'ansi.txt', encoding: expected.encoding, snippet: `${expected.text} NEEDLE` };
    const told = `the real code page is ${page}, the planted program names ${fakePage} and was run by the bare name in the control`;

    await t.test('AC6: a reg.exe planted in the server working folder (= FILES_ROOT) is not run', async s => {
      const root = fixture(s), marker = plant(root, fakePage, [path.join(root, 'reg.exe')]);
      controlBareName(root, marker, fakePage);
      const { token, hit } = await search(root);
      verdict(s, `AC6, reg.exe planted in the server working folder; ${told}; file_search`, answer(hit, marker, token), wanted);
    });

    await t.test('AC6: a reg.exe planted in the first PATH folder is not run', async s => {
      // The working folder holds only the script and the data; the program file is elsewhere, first in PATH.
      const root = fixture(s), bin = fixture(s), marker = plant(root, fakePage, [path.join(bin, 'reg.exe')]);
      const env = { [PATH_KEY]: bin + path.delimiter + (process.env[PATH_KEY] ?? '') };
      controlBareName(root, marker, fakePage, { ...process.env, ...env });
      const { token, hit } = await search(root, env);
      verdict(s, `AC6, reg.exe planted in the first PATH folder; ${told}; file_search`, answer(hit, marker, token), wanted);
    });

    await t.test('AC7: nothing is started when SystemRoot is not a full path', async s => {
      // A path built from such a SystemRoot would point into the working folder, where reg.exe is planted.
      const dir = fixture(s), system32 = path.join(dir, 'System32', 'reg.exe');
      const marker = plant(dir, fakePage, [system32, path.join(dir, 'Windows', 'System32', 'reg.exe')]);
      const control = spawnSync(system32, REG_ARGS, { cwd: dir, encoding: 'utf8', windowsHide: true, timeout: 60000 });
      assert.deepEqual({ status: control.status, plantedRan: ran(marker) }, { status: 0, plantedRan: true }, 'Control: the planted program must be runnable');
      fs.rmSync(marker);
      // One process per value: the server asks for the code page once and keeps the answer.
      fs.writeFileSync(path.join(dir, 'decode.mjs'), [
        `if (process.env.REG_TEST_ROOT === undefined) delete process.env.SystemRoot; else process.env.SystemRoot = process.env.REG_TEST_ROOT;`,
        `const { decodeText } = await import(${JSON.stringify(pathToFileURL(TEXT_JS).href)});`,
        `process.stdout.write(JSON.stringify(decodeText(Buffer.from(${JSON.stringify([...BYTES])}))));`, ''].join('\n'));
      const { REG_TEST_ROOT: _unused, ...clean } = process.env;
      const observed = {}, required = {};
      for (const value of ['.', `${path.parse(dir).root.slice(0, 2)}Windows`, undefined]) {
        const run = spawnSync(process.execPath, ['decode.mjs'], { cwd: dir, env: value === undefined ? clean : { ...clean, REG_TEST_ROOT: value },
          encoding: 'utf8', windowsHide: true, timeout: 60000 });
        assert.equal(run.status, 0, `SystemRoot=${value}: the decoding process failed`);
        observed[`SystemRoot=${value}`] = { plantedRan: ran(marker), encoding: JSON.parse(run.stdout).encoding };
        required[`SystemRoot=${value}`] = { plantedRan: false, encoding: 'utf-8' };
        fs.rmSync(marker, { force: true });
      }
      verdict(s, 'AC7, reg.exe planted under System32 and Windows\\System32 of the working folder (runnable in the control); decodeText', observed, required);
    });
  });
