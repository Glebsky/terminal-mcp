// SPEC-011 R4c: the TS and Rust servers started with the same settings, nothing forced by a fixture.
// Each server gets a clean environment (system variables and the settings of the case), its own free port
// and a temporary root that is also its working folder, so neither ever reads the owner's .env.
import { spawn } from 'node:child_process';
import http from 'node:http';
import net from 'node:net';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { randomBytes } from 'node:crypto';
import { fileURLToPath } from 'node:url';

const repo = fileURLToPath(new URL('../../', import.meta.url));
export const TS_ENTRY = path.join(repo, 'dist', 'index.js');
export const RUST_BIN = process.env.RUST_MCP_BIN ?? path.join(repo, 'target', 'debug', 'mcp-terminal-server.exe');
export const SIDES = ['ts', 'rust'];
export const newKey = () => randomBytes(32).toString('hex');

export function freePort() {
  return new Promise((resolve, reject) => {
    const s = net.createServer();
    s.once('error', reject);
    s.listen(0, '127.0.0.1', () => { const { port } = s.address(); s.close(() => resolve(port)); });
  });
}

const system = () => Object.fromEntries(Object.entries(process.env).filter(([k]) =>
  /^(systemroot|windir|temp|tmp|path|pathext|comspec|userprofile|localappdata|appdata)$/i.test(k)));

/**
 * Starts one server. `settings` may use `{port}` and `{root}`, replaced with this server's own values.
 * Unless the case names them, PORT, FILES_ROOT, MCP_CONTROL, TUNNEL_PROVIDER and DOTENV_PATH (a missing file
 * in the root) are set, so that a case says only what it is about. A value of `undefined` leaves a
 * variable out entirely, to test its default.
 * Resolves to `{ ready, refusal, url, port, root, stop }`: `ready` after `server:ready`, otherwise the
 * first line of the reason the process gave when it exited.
 */
export async function launch(side, settings = {}, { files = {} } = {}) {
  const port = await freePort();
  const root = fs.mkdtempSync(path.join(os.tmpdir(), `mcp-r4c-${side}-`));
  for (const [name, text] of Object.entries(files)) {
    fs.mkdirSync(path.dirname(path.join(root, name)), { recursive: true });
    fs.writeFileSync(path.join(root, name), text.replaceAll('{port}', String(port)).replaceAll('{root}', root));
  }
  const base = { PORT: String(port), FILES_ROOT: root, MCP_CONTROL: 'stdio', TUNNEL_PROVIDER: 'none', DOTENV_PATH: path.join(root, 'missing.env') };
  const env = { ...system() };
  for (const [name, value] of Object.entries({ ...base, ...settings })) {
    if (value === undefined) continue;
    env[name] = String(value).replaceAll('{port}', String(port)).replaceAll('{root}', root);
  }
  const [program, args] = side === 'ts' ? [process.execPath, [TS_ENTRY]] : [RUST_BIN, []];
  const child = spawn(program, args, { cwd: root, env, stdio: ['pipe', 'pipe', 'pipe'], windowsHide: true });
  child.stdin.on('error', () => {});
  let out = '', err = '';
  child.stdout.setEncoding('utf8').on('data', d => { out += d; });
  child.stderr.setEncoding('utf8').on('data', d => { err += d; });
  const exited = new Promise(resolve => child.once('close', code => resolve(code)));
  const ready = await new Promise(resolve => {
    const timer = setInterval(() => { if (/\[CTL\] .*"server:ready"/.test(out)) { clearInterval(timer); resolve(true); } }, 50);
    exited.then(() => { clearInterval(timer); resolve(/\[CTL\] .*"server:ready"/.test(out)); });
    setTimeout(() => { clearInterval(timer); resolve(null); }, 30000);
  });
  const reason = () => (err.split(/\r?\n/).find(Boolean) ?? out.split(/\r?\n/).find(l => l.includes('server:error')) ?? '').slice(0, 300);
  async function stop() {
    if (child.exitCode === null) {
      child.stdin.end();
      const done = await Promise.race([exited.then(() => true), new Promise(r => setTimeout(() => r(false), 5000))]);
      if (!done) { child.kill(); await exited; }
    }
    fs.rmSync(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
  }
  return { side, ready, refusal: ready ? null : reason(), url: `http://127.0.0.1:${port}`, port, root, stop, output: () => out, errors: () => err };
}

/** Both servers with the same settings; stopped when the test ends. */
export async function pair(t, settings = {}, options = {}) {
  const both = {};
  for (const side of SIDES) both[side] = await launch(side, settings, options);
  t.after(() => Promise.all(SIDES.map(side => both[side].stop())));
  return both;
}

/**
 * One raw HTTP request. `headers` is a list of pairs, so that a Host can be set, repeated or left out.
 * The default Host is the server's own `127.0.0.1:port`. Resolves to status, lower-case headers and body.
 */
export function hit(server, { method = 'GET', route = '/health', headers, body } = {}) {
  const list = headers ?? [['Host', `127.0.0.1:${server.port}`]];
  const flat = list.flatMap(([k, v]) => [k, String(v).replaceAll('{port}', String(server.port))]);
  return new Promise((resolve, reject) => {
    const req = http.request({ host: '127.0.0.1', port: server.port, method, path: route.replaceAll('{port}', String(server.port)), headers: flat, setHost: false, timeout: 10000 }, res => {
      let text = '';
      res.setEncoding('utf8').on('data', d => { text += d; }).on('end', () => resolve({ status: res.statusCode, headers: res.headers, body: text }));
      // An event stream stays open: its status and headers are enough.
      if ((res.headers['content-type'] ?? '').includes('text/event-stream')) { req.destroy(); resolve({ status: res.statusCode, headers: res.headers, body: '<stream>' }); }
    });
    req.on('timeout', () => req.destroy(new Error('request timed out')));
    req.on('error', error => (error.code === 'ECONNRESET' ? null : reject(error)));
    if (body !== undefined) req.write(body);
    req.end();
  });
}

/** What is compared of an answer: status, the body of a refusal and the headers that tell why. */
export function shape(answer) {
  const refused = answer.status >= 400;
  return {
    status: answer.status,
    body: refused ? answer.body : undefined,
    'www-authenticate': answer.headers['www-authenticate'],
    'retry-after': answer.headers['retry-after'] === undefined ? undefined : Number(answer.headers['retry-after']) > 0,
  };
}

export const LIST = JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'tools/list' });
export const MCP_HEADERS = [['Content-Type', 'application/json'], ['Accept', 'application/json, text/event-stream']];
