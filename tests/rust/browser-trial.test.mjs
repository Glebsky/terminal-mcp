// SPEC-011 R4b, the browser trial: the trial build of the Rust server against the TS reference, call by call.
// Edge without a window, the same browser program for both, temporary profiles, a local page of this test.
// Port 9222 and the owner's profile are never used; only browsers this test or the servers started are ended.
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs/promises';
import { existsSync } from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { pathToFileURL } from 'node:url';
import { connect } from '../conformance/_client.mjs';
import { ask, comparer, kind, refusals, servers } from './_pair.mjs';

// The audit records of the browser tools, without their time; a tab number only where tab order is fixed.
async function browserAudit(file, numbered = true) {
  return (await refusals(file)).filter(r => r.action.startsWith('BROWSER_'))
    .map(r => r.action === 'BROWSER_SCREENSHOT' ? { ...r, sizeBytes: r.sizeBytes > 100 } : r)
    .map(r => { if (numbered || r.action !== 'BROWSER_SELECT_TAB') return r; const { index, ...rest } = r; return rest; });
}
import { isDeepStrictEqual } from 'node:util';

const EDGE = [process.env['ProgramFiles(x86)'], process.env.ProgramFiles, process.env.LOCALAPPDATA]
  .filter(Boolean).map(base => path.join(base, 'Microsoft', 'Edge', 'Application', 'msedge.exe')).find(existsSync);
const delay = ms => new Promise(resolve => setTimeout(resolve, ms));
const page = name => `<!doctype html><html><head><meta charset="utf-8"><title>${name}</title></head>` +
  `<body><h1 id="h">Привет, ${name} 😀</h1><p class="x">tail ж</p></body></html>`;

async function site() {
  const server = http.createServer((req, res) => {
    const name = req.url.slice(1) || 'root';
    res.writeHead(name === 'missing' ? 404 : 200, { 'content-type': 'text/html; charset=utf-8' });
    res.end(page(name));
  });
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  return { server, base: `http://127.0.0.1:${server.address().port}` };
}

async function plant() {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), 'mcp-browser-'));
  const outside = await fs.mkdtemp(path.join(os.tmpdir(), 'mcp-browser-out-'));
  const at = (...parts) => path.join(root, ...parts);
  await fs.mkdir(at('.fixture-settings'), { recursive: true });
  await fs.writeFile(at('inside.html'), page('inside'));
  await fs.writeFile(path.join(outside, 'outside.html'), page('outside'));
  for (const name of ['audit-ts.jsonl', 'audit-rust.jsonl']) await fs.writeFile(at(name), '');
  const cleanup = async () => { for (const dir of [root, outside]) await fs.rm(dir, { recursive: true, force: true, maxRetries: 6, retryDelay: 300 }); };
  return { root, outside, at, cleanup };
}

/** A browser of this test with a debugging port, its own profile and two pages of the local site. */
async function outsideBrowser(base, profile) {
  const port = 39000 + Math.floor(Math.random() * 900);
  const child = spawn(EDGE, ['--headless=new', '--no-first-run', '--no-default-browser-check', '--disable-sync',
    `--user-data-dir=${profile}`, `--remote-debugging-port=${port}`, 'about:blank'], { stdio: ['ignore', 'ignore', 'pipe'] });
  child.stderr.resume();
  const endpoint = `http://127.0.0.1:${port}`;
  let ws;
  for (let i = 0; i < 40 && !ws; i++) {
    await delay(250);
    try { ws = (await (await fetch(endpoint + '/json/version')).json()).webSocketDebuggerUrl; } catch { /* not yet */ }
  }
  assert.ok(ws, 'the test browser did not open its debugging port');
  for (const name of ['alpha', 'beta']) await fetch(`${endpoint}/json/new?${base}/${name}`, { method: 'PUT' });
  await delay(800);
  return { child, port, ws };
}

// The order of tabs of a browser neither server started is not fixed even in TS: puppeteer lists them in the
// order it happened to attach (seen 09.12.2026: alpha, beta, blank in one run, blank, alpha, beta in the next).
// Those answers are compared as sets of tabs, without their numbers.
function unordered(answer) {
  if (kind(answer) !== 'ok') return answer;
  const value = JSON.parse(answer.result.content[0].text);
  const strip = tab => { const { index, ...rest } = tab; return rest; };
  if (value.tabs) value.tabs = value.tabs.map(strip).sort((x, y) => x.url.localeCompare(y.url));
  if (value.active_tab) value.active_tab = strip(value.active_tab);
  delete value.index;
  return value;
}

const trial = process.platform === 'win32' && EDGE ? false : 'needs Windows with Microsoft Edge';

test('R4b: the trial browser tools answer as TS on Edge', { skip: trial, timeout: 240000 }, async t => {
  const f = await plant();
  const { server, base } = await site();
  const profile = await fs.mkdtemp(path.join(os.tmpdir(), 'mcp-browser-edge-'));
  let pair, a, b, outside;
  try {
    pair = await servers(t, f, { BROWSER_EXECUTABLE_PATH: EDGE, BROWSER_CDP_URL: '',
      PROTECTED_PATHS: [f.at('audit-ts.jsonl'), f.at('audit-rust.jsonl')].join(';') });
    a = await connect(pair.ts); b = await connect(pair.rs);
    const names = (await b.listTools()).tools.map(x => x.name);
    assert.ok(names.includes('browser_open'), 'the Rust server offers no browser tools');
    const c = comparer(), go = c.lane(a, b);
    let n = 0;
    const call = (name, args, expect) => go(`${++n} ${name} ${JSON.stringify(args)}`, name, args, expect);

    // Lifecycle and reading on a browser each server starts for itself.
    await call('browser_list_tabs', {}, 'err');
    await call('browser_open', { url: base.replace('http://', '') + '/one', headless: true, browser: 'edge' }, 'ok');
    await call('browser_get_content', {}, 'ok');
    await call('browser_get_content', { type: 'title' }, 'ok');
    await call('browser_get_content', { type: 'html', selector: '#h' }, 'ok');
    await call('browser_get_content', { selector: '.x' }, 'ok');
    await call('browser_get_content', { offset: 12, length: 1 }, 'ok');
    await call('browser_get_content', { offset: 13, length: 3 }, 'ok');
    await call('browser_get_content', { offset: 999 }, 'ok');
    await call('browser_get_content', { selector: '#nope' }, 'err');
    await call('browser_open', { url: 'javascript:alert(1)' }, 'err');
    await call('browser_open', { url: 'http://[' }, 'err');
    await call('browser_open', { url: pathToFileURL(path.join(f.outside, 'outside.html')).href, headless: true, browser: 'edge' }, 'err');
    await call('browser_open', { url: pathToFileURL(f.at('inside.html')).href, headless: true, browser: 'edge' }, 'ok');
    await call('browser_open', { url: base + '/missing', headless: true, browser: 'edge' }, 'ok');
    await call('browser_list_tabs', {}, 'ok');
    await call('browser_select_tab', { index: 5 }, 'err');
    await call('browser_select_tab', { title_contains: 'MISS' }, 'ok');
    await call('browser_select_tab', { url_contains: 'nothing-like-this' }, 'err');
    await call('browser_connect', { endpoint: 'http://10.1.1.1:9222' }, 'err');
    await call('browser_connect', { endpoint: 'ftp://127.0.0.1:1' }, 'err');
    await call('browser_close', {}, 'ok');
    await call('browser_close', {}, 'ok');

    // Tabs of a browser neither server started: both look at the same one, one call after the other.
    outside = await outsideBrowser(base, profile);
    const loose = [];
    const either = async (name, args, expect) => {
      const id = `${++n} ${name} ${JSON.stringify(args)}`;
      const want = await ask(a, name, args), got = await ask(b, name, args);
      c.log.push({ id, name, args, expect, ts: want, rust: got });
      if (kind(want) !== expect || !isDeepStrictEqual(unordered(got), unordered(want))) loose.push(id);
    };
    await either('browser_connect', { endpoint: String(outside.port + 1) }, 'err');
    await either('browser_connect', { endpoint: String(outside.port) }, 'ok');
    await either('browser_list_tabs', {}, 'ok');
    await either('browser_select_tab', { url_contains: 'BETA' }, 'ok');
    await either('browser_get_content', { type: 'title' }, 'ok');
    await either('browser_select_tab', { title_contains: 'alpha' }, 'ok');
    await either('browser_get_content', {}, 'ok');
    await either('browser_connect', { endpoint: outside.ws }, 'ok');
    await either('browser_close', {}, 'ok');
    assert.deepEqual(loose, [], 'Rust differs from TS on the attached browser');
    assert.equal(outside.child.exitCode, null, 'an attached browser keeps running after browser_close');
    assert.deepEqual(await browserAudit(f.at('audit-rust.jsonl'), false), await browserAudit(f.at('audit-ts.jsonl'), false), 'BROWSER_* audit records differ');
    await c.finish();
  } finally {
    for (const client of [a, b]) await client?.close?.().catch(() => {});
    await pair?.ts?.stop?.();
    outside?.child.kill();
    server.close();
    await delay(800);
    await fs.rm(profile, { recursive: true, force: true, maxRetries: 6, retryDelay: 300 }).catch(() => {});
    await f.cleanup().catch(() => {});
  }
});
