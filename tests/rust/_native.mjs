// Own the child, its temp directory and loopback port. Never use MCP_URL, the live app or a .env file.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import fs from 'node:fs/promises';
import http from 'node:http';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const repo = fileURLToPath(new URL('../../', import.meta.url));
const exe = 'mcp-terminal-server' + (process.platform === 'win32' ? '.exe' : '');
const binary = process.env.RUST_MCP_BIN || path.join(repo, 'target', 'debug', exe);
const delay = ms => new Promise(resolve => setTimeout(resolve, ms));

// Tools the Rust server implements, in the order the TS server registers them (SPEC-011). Nothing else is advertised.
// Since R4b all 24: the browser tools follow the others, as in TS.
export const NATIVE_TOOLS = ['terminal_execute', 'file_read', 'file_write', 'file_replace', 'file_search', 'file_list', 'file_stat', 'file_mkdir', 'file_move', 'file_delete', 'workspace_get_cwd', 'workspace_set_cwd',
  'browser_open', 'browser_navigate', 'browser_evaluate', 'browser_click', 'browser_type', 'browser_get_content', 'browser_screenshot', 'browser_connect', 'browser_list_tabs', 'browser_select_tab', 'browser_new_tab', 'browser_close'];
const contract = JSON.parse(await fs.readFile(new URL('../../contracts/tools.json', import.meta.url), 'utf8'));
/** Their descriptors from the locked contract: as registered, or sorted by name the way `toolContract` returns them. */
export const nativeCatalog = (sorted = false) =>
  (sorted ? [...NATIVE_TOOLS].sort() : NATIVE_TOOLS).map(name => contract.find(tool => tool.name === name));

export async function within(promise, ms, label) {
  let timer;
  try {
    return await Promise.race([promise, new Promise((_, reject) => {
      timer = setTimeout(() => reject(new Error(label)), ms);
    })]);
  } finally { clearTimeout(timer); }
}
export async function reserve(port = 0) {
  const server = net.createServer();
  await new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(port, '127.0.0.1', resolve);
  });
  return server;
}
export function release(server) {
  return new Promise((resolve, reject) => server.close(e => e ? reject(e) : resolve()));
}
async function freePort() {
  const reservation = await reserve();
  const port = reservation.address().port;
  await release(reservation);
  return port;
}
export async function start(t, options = {}) {
  assert.ok(path.isAbsolute(binary), 'RUST_MCP_BIN must be an absolute path');
  await fs.access(binary);
  const port = options.port ?? await freePort();
  // `options.root` is a tree the caller prepared and removes itself.
  const scratch = options.root ?? await fs.mkdtemp(path.join(os.tmpdir(), 'mcp-conf-'));
  let root = scratch;
  if (options.aliasRoot) {
    const real = path.join(scratch,'physical');
    root = path.join(scratch,'visible-root');
    try {
      await fs.mkdir(real);
      await fs.symlink(real,root,process.platform === 'win32' ? 'junction' : 'dir');
    } catch (e) { await fs.rm(scratch,{recursive:true,force:true,maxRetries:3}); throw e; }
  }
  const key = randomBytes(32).toString('hex');
  const osEnv = Object.fromEntries(Object.entries(process.env).filter(([k]) =>
    /^(systemroot|windir|temp|tmp|locale|lang)$/i.test(k)));
  const env = {
    ...osEnv, HOST: '127.0.0.1', PORT: String(port), FILES_ROOT: options.dotRoot ? root + path.sep + '.' + path.sep : root,
    MCP_CONTROL: 'stdio', MCP_API_KEY: key, AUTH_METHODS: 'bearer',
    FULL_ACCESS: 'false', TUNNEL_PROVIDER: 'none', ...options.env,
  };
  const child = spawn(binary, [], { cwd: root, env, stdio: ['pipe','pipe','pipe'], windowsHide: true });
  child.stdin.on('error', () => {});
  let stdout = '', stderr = '', ended = false;
  child.stdout.setEncoding('utf8').on('data', data => { stdout += data; });
  child.stderr.setEncoding('utf8').on('data', data => { stderr += data; });
  const exit = new Promise((resolve, reject) => {
    child.once('error', error => { ended = true; reject(error); });
    child.once('close', code => { ended = true; resolve(code); });
  });
  exit.catch(() => {}); // Observed in wait/teardown; avoid unhandled rejection during startup.
  const events = () => stdout.split('\n').slice(0, -1).filter(l => l.startsWith('[CTL] ')).map(l => JSON.parse(l.slice(6)));
  async function wait(type) {
    const until = Date.now() + 7000;
    while (Date.now() < until) {
      if (events().some(e => e.type === type)) return;
      if (ended) throw new Error(`Native child exited (${await exit}) before ${type}`);
      await delay(15);
    }
    throw new Error(`Missing native control frame: ${type}`);
  }
  t.after(async () => {
    try {
      if (!ended) {
        child.stdin.end();
        try { await within(exit, 4000, 'EOF cleanup timeout'); }
        catch { child.kill(); await within(exit, 4500, 'Native fixture did not exit'); }
      }
      assert.ok(!stdout.includes(key) && !stderr.includes(key), 'A fixture credential appeared in child output');
    } finally { if (!options.root) await fs.rm(scratch, { recursive: true, force: true, maxRetries: 3 }); }
  });
  if (options.ready !== false) await wait('server:ready');
  return { port, root, key, child, exit, events, wait, output: () => stdout, mcpUrl: `http://127.0.0.1:${port}/mcp` };
}
export async function request(s, route, { body, raw, headers = {}, auth = true } = {}) {
  // `raw` is sent exactly as given, for input that is deliberately not a valid JSON-RPC message.
  const bytes = raw !== undefined ? raw : body === undefined ? undefined : JSON.stringify(body);
  const response = new Promise((resolve, reject) => {
    const req = http.request({
      host: '127.0.0.1', port: s.port, path: route, agent: false,
      method: bytes === undefined ? 'GET' : 'POST',
      headers: { Accept: 'application/json, text/event-stream',
        ...(bytes === undefined ? {} : { 'Content-Type': 'application/json' }),
        ...(auth ? { Authorization: 'Bearer ' + s.key } : {}), ...headers },
    }, res => {
      let data = '';
      res.setEncoding('utf8');
      res.on('data', x => { data += x; });
      res.on('error', reject);
      res.on('end', () => resolve({ status: res.statusCode, data, headers: res.headers }));
    });
    req.on('error', reject);
    req.setTimeout(6000, () => req.destroy(new Error('Fixture request timeout')));
    req.end(bytes);
  });
  return within(response, 8000, 'Fixture response timeout');
}
// A minimal reader for a long-lived text/event-stream response (GET /sse). The caller owns it and must close() it.
export function openStream(s, { headers = {}, auth = true } = {}) {
  const opening = new Promise((resolve, reject) => {
    const req = http.request({
      host: '127.0.0.1', port: s.port, path: '/sse', agent: false, method: 'GET',
      headers: { Accept: 'text/event-stream', ...(auth ? { Authorization: 'Bearer ' + s.key } : {}), ...headers },
    }, res => {
      const stream = { status: res.statusCode, headers: res.headers, events: [], text: '', bytes: 0, ended: false };
      let pending = '';
      res.setEncoding('utf8');
      res.on('error', () => {}); // A deliberate close() resets the socket; `done` reports the end.
      res.on('data', chunk => {
        stream.text += chunk; stream.bytes += Buffer.byteLength(chunk); pending += chunk;
        for (let cut; (cut = pending.indexOf('\n\n')) >= 0; pending = pending.slice(cut + 2)) {
          const event = { event: 'message', data: [] };
          for (const line of pending.slice(0, cut).split('\n')) {
            if (line.startsWith('event:')) event.event = line.slice(6).trim();
            else if (line.startsWith('data:')) event.data.push(line.slice(5).replace(/^ /, ''));
          }
          stream.events.push({ event: event.event, data: event.data.join('\n') });
        }
      });
      stream.done = new Promise(done => {
        const finish = () => { stream.ended = true; done(); };
        res.once('close', finish);
        req.once('close', finish);
      });
      stream.wait = async (predicate, ms = 4000, what = 'stream event') => {
        for (const until = Date.now() + ms; ;) {
          const found = stream.events.find(predicate);
          if (found) return found;
          if (stream.ended) throw new Error(`Stream ended before ${what}`);
          if (Date.now() >= until) throw new Error(`Missing ${what}`);
          await delay(10);
        }
      };
      const parsed = event => { try { return JSON.parse(event.data); } catch { return undefined; } };
      stream.message = async (id, ms = 4000) =>
        parsed(await stream.wait(e => e.event === 'message' && parsed(e)?.id === id, ms, `reply ${id}`));
      stream.close = () => { req.destroy(); return stream.done; };
      resolve(stream);
    });
    req.on('error', reject);
    req.end();
  });
  return within(opening, 8000, 'Fixture stream timeout');
}
