// SPEC-011 R4b, the port of all browser tools: navigate, evaluate, click, type, screenshot and new_tab of the
// Rust server against the TS reference, call by call, on Edge without a window and a local page of this test.
// Port 9222 and the owner's profile are never used; only browsers the servers started are ended.
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs/promises';
import { existsSync } from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import { isDeepStrictEqual } from 'node:util';
import { connect } from '../conformance/_client.mjs';
import { ask, comparer, kind, refusals, servers } from './_pair.mjs';

// The audit records of the browser tools, without their time; a tab number only where tab order is fixed,`n// the size of a screenshot only as "not empty" (the pixels of two browsers differ).
async function browserAudit(file, numbered = true) {
  return (await refusals(file)).filter(r => r.action.startsWith('BROWSER_'))
    .map(r => r.action === 'BROWSER_SCREENSHOT' ? { ...r, sizeBytes: r.sizeBytes > 100 } : r)
    .map(r => { if (numbered || r.action !== 'BROWSER_SELECT_TAB') return r; const { index, ...rest } = r; return rest; });
}

const EDGE = [process.env['ProgramFiles(x86)'], process.env.ProgramFiles, process.env.LOCALAPPDATA]
  .filter(Boolean).map(base => path.join(base, 'Microsoft', 'Edge', 'Application', 'msedge.exe')).find(existsSync);
const delay = ms => new Promise(resolve => setTimeout(resolve, ms));
const FORM = '<!doctype html><html><head><meta charset="utf-8"><title>form</title></head><body>' +
  '<input id="q" value="old"><textarea id="t">long text</textarea>' +
  '<button id="b" onclick="document.title = \'clicked \' + document.getElementById(\'q\').value">go</button>' +
  '<div id="hidden" style="display:none">x</div></body></html>';
const page = name => `<!doctype html><html><head><meta charset="utf-8"><title>${name}</title></head>` +
  `<body><h1>${name} \u0416</h1></body></html>`;

async function site() {
  const server = http.createServer((req, res) => {
    const name = req.url.slice(1) || 'root';
    res.writeHead(name === 'missing' ? 404 : 200, { 'content-type': 'text/html; charset=utf-8' });
    res.end(name === 'form' ? FORM : page(name));
  });
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  return { server, base: `http://127.0.0.1:${server.address().port}` };
}

async function plant() {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), 'mcp-browser-act-'));
  const at = (...parts) => path.join(root, ...parts);
  await fs.mkdir(at('.fixture-settings'), { recursive: true });
  for (const name of ['audit-ts.jsonl', 'audit-rust.jsonl']) await fs.writeFile(at(name), '');
  const cleanup = () => fs.rm(root, { recursive: true, force: true, maxRetries: 6, retryDelay: 300 });
  return { root, at, cleanup };
}

// The pixels of two browsers are not the same bytes: a screenshot is compared by its fields without the picture.
function picture(answer) {
  if (kind(answer) !== 'ok') return answer;
  const { base64, size_bytes, ...rest } = JSON.parse(answer.result.content[0].text);
  return { ...rest, png: base64 === undefined ? null : Buffer.from(base64, 'base64').subarray(1, 4).toString(), sized: size_bytes > 100 };
}

const trial = process.platform === 'win32' && EDGE ? false : 'needs Windows with Microsoft Edge';

test('R4b: navigate, evaluate, click, type, screenshot and new_tab answer as TS on Edge', { skip: trial, timeout: 240000 }, async t => {
  const f = await plant();
  const { server, base } = await site();
  let pair, a, b;
  try {
    pair = await servers(t, f, { BROWSER_EXECUTABLE_PATH: EDGE, BROWSER_CDP_URL: '',
      PROTECTED_PATHS: [f.at('audit-ts.jsonl'), f.at('audit-rust.jsonl')].join(';') });
    a = await connect(pair.ts); b = await connect(pair.rs);
    const names = (await b.listTools()).tools.map(x => x.name);
    assert.ok(names.includes('browser_navigate'), 'the Rust server offers no browser tools');
    const c = comparer(), go = c.lane(a, b);
    let n = 0;
    const call = (name, args, expect) => go(`${++n} ${name} ${JSON.stringify(args)}`, name, args, expect);
    const shots = [];
    const shot = async args => {
      const id = `${++n} browser_screenshot ${JSON.stringify(args)}`;
      const want = await ask(a, 'browser_screenshot', args), got = await ask(b, 'browser_screenshot', args);
      c.log.push({ id, name: 'browser_screenshot', args, expect: 'ok', ts: picture(want), rust: picture(got) });
      if (kind(want) !== 'ok' || !isDeepStrictEqual(picture(got), picture(want))) shots.push(id);
    };

    await call('browser_open', { url: base + '/form', headless: true, browser: 'edge' }, 'ok');
    await call('browser_evaluate', { script: 'document.title' }, 'ok');
    await call('browser_evaluate', { script: 'return 1 + 1' }, 'ok');
    await call('browser_evaluate', { script: '({ a: [1, "x", true], b: null, c: { d: 2.5 } })' }, 'ok');
    await call('browser_evaluate', { script: 'undefined' }, 'ok');
    await call('browser_evaluate', { script: 'document.body' }, 'ok');
    await call('browser_evaluate', { script: 'throw new Error("boom")' }, 'err');
    await call('browser_evaluate', { script: 'await new Promise(r => setTimeout(() => r("late"), 50))' }, 'ok');
    await call('browser_evaluate', { script: '' }, 'err');
    await call('browser_type', { selector: '#q', text: 'new' }, 'ok');
    await call('browser_evaluate', { script: 'document.getElementById("q").value' }, 'ok');
    await call('browser_type', { selector: '#q', text: '\u0416 2', clear: true }, 'ok');
    await call('browser_type', { selector: '#t', text: '', clear: true }, 'ok');
    await call('browser_evaluate', { script: '[document.getElementById("q").value, document.getElementById("t").value]' }, 'ok');
    await call('browser_type', { selector: '#nope', text: 'x', timeout_ms: 300 }, 'err');
    await call('browser_type', { selector: '#hidden', text: 'x', timeout_ms: 300 }, 'err');
    await call('browser_click', { selector: '#b' }, 'ok');
    await call('browser_get_content', { type: 'title' }, 'ok');
    await call('browser_click', { selector: '#nope', timeout_ms: 300 }, 'err');
    await call('browser_click', { selector: '#b', timeout_ms: 0 }, 'err');
    await call('browser_navigate', { url: base + '/one' }, 'ok');
    await call('browser_navigate', { url: base + '/missing', wait_until: 'domcontentloaded' }, 'ok');
    await call('browser_navigate', { url: base + '/two', wait_until: 'networkidle0' }, 'ok');
    await call('browser_navigate', { url: 'javascript:alert(1)' }, 'err');
    await call('browser_navigate', { url: base + '/one', wait_until: 'never' }, 'err');
    await shot({});
    await shot({ full_page: true });
    await shot({ path: 'shots/one.png' });
    await call('browser_new_tab', {}, 'ok');
    await call('browser_new_tab', { url: base + '/beta' }, 'ok');
    await call('browser_new_tab', { url: 'javascript:alert(1)' }, 'err');
    await call('browser_list_tabs', {}, 'ok');
    await call('browser_close', {}, 'ok');
    await call('browser_navigate', { url: base + '/one' }, 'ok');
    await call('browser_close', {}, 'ok');
    assert.deepEqual(shots, [], 'Rust screenshots differ from TS');
    assert.ok(existsSync(f.at('shots', 'one.png')), 'the screenshot file is written');
    assert.deepEqual(await browserAudit(f.at('audit-rust.jsonl')), await browserAudit(f.at('audit-ts.jsonl')), 'BROWSER_* audit records differ');
    await c.finish();
  } finally {
    for (const client of [a, b]) await client?.close?.().catch(() => {});
    await pair?.ts?.stop?.();
    server.close();
    await delay(800);
    await f.cleanup().catch(() => {});
  }
});
