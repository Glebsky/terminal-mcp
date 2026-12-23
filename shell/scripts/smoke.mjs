// Starts the built shell in a profile of its own and checks through the debugging port of WebView2 that
// the unchanged interface is loaded, the bridge reaches the manager, the server starts and answers,
// a second start makes no second window, and closing the window stops the server and frees the port
// (SPEC-012 AC5, AC6). Nothing of the working application is read or touched: the settings live in a
// temporary folder and the port is a free one.
//
//   node shell/scripts/smoke.mjs [--engine=rust] [--program <mcp-shell-app.exe>]
//   node shell/scripts/smoke.mjs [--engine=rust] --zip <portable ZIP>   the delivery (AC5, AC7)
//   node shell/scripts/smoke.mjs [--engine=rust] --installer <setup.exe>   installs, checks, removes
import { spawn, spawnSync } from 'node:child_process';
import fs from 'node:fs/promises';
import { existsSync, readFileSync } from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../../', import.meta.url));
const argument = (name) => { const at = process.argv.indexOf(name); return at < 0 ? null : process.argv[at + 1]; };
let program = argument('--program') ?? path.join(root, 'shell', 'target', 'debug', 'mcp-shell-app.exe');
// `auto` names the file package.mjs made for the version in package.json.
const made = (given, kind) => (given === 'auto' ? path.join(root, 'shell', 'out', `MCP-Terminal-Shell-${JSON.parse(readFileSync(path.join(root, 'package.json'), 'utf8')).version}-${kind}`) : given);
const zip = made(argument('--zip'), 'portable.zip');
const installer = made(argument('--installer'), 'setup.exe');
const rust = process.argv.includes('--engine=rust');

const freePort = () => new Promise((resolve, reject) => {
  const server = net.createServer().once('error', reject).listen(0, '127.0.0.1', () => { const { port } = server.address(); server.close(() => resolve(port)); });
});
const portOpen = (port) => new Promise((resolve) => {
  const socket = net.connect(port, '127.0.0.1').once('connect', () => { socket.destroy(); resolve(true); }).once('error', () => resolve(false));
});
// The debugging switch of each running WebView2 process, or that it has none.
// The debugging switch and the profile folder of each WebView2 browser process (the children carry --type=).
const WEBVIEW_QUERY = String.raw`Get-CimInstance Win32_Process | Where-Object Name -eq 'msedgewebview2.exe' | Where-Object CommandLine -notmatch '--type=' | ForEach-Object { $p = if ($_.CommandLine -match 'remote-debugging-port=\d+') { $Matches[0] } else { 'no-debug-switch' }; $d = if ($_.CommandLine -match 'user-data-dir="?([^"]+)') { Split-Path $Matches[1] -Leaf } else { 'no-dir' }; "$p@$d" } | Select-Object -First 4`;
const RUNTIME_QUERY = String.raw`(Get-ItemProperty 'HKLM:\SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}' -ErrorAction SilentlyContinue).pv`;
const powershell = (command) => spawnSync('powershell', ['-NoProfile', '-Command', command], { encoding: 'utf8' }).stdout?.trim().split(/\r?\n/).join(',') || 'none';
// DevToolsActivePort files under `roots` (a few levels deep), with the port they name.
async function findDevTools(roots) {
  const found = [];
  async function walk(dir, depth) {
    if (depth > 4 || found.length > 3) return;
    const entries = await fs.readdir(dir, { withFileTypes: true }).catch(() => []);
    for (const entry of entries) {
      const at = path.join(dir, entry.name);
      if (entry.isFile() && entry.name === 'DevToolsActivePort') found.push(`${at}=${(await fs.readFile(at, 'utf8').catch(() => '?')).split(/\r?\n/)[0]}`);
      else if (entry.isDirectory()) await walk(at, depth + 1);
    }
  }
  for (const root of roots) await walk(root, 0);
  return found.length ? found.join(' | ') : 'none';
}
async function until(what, check, ms = 30000) {
  const end = Date.now() + ms;
  for (;;) {
    const value = await check().catch(() => null);
    if (value) return value;
    if (Date.now() > end) throw new Error(`did not observe: ${what}`);
    await delay(200);
  }
}

// The profile folders of the pilot's WebView2. Removed at the end only if this run made them.
const webviewData = path.join(process.env.LOCALAPPDATA ?? os.tmpdir(), 'com.mcpterminal.shell.pilot');
const hadWebviewData = existsSync(webviewData);

// The runner's temporary folder is told by its short name (RUNNER~1), the program says the long one: compare the long one.
const temporary = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), 'mcp-shell-smoke-')));
const [debugPort, serverPort] = [await freePort(), await freePort()];
// A profile of this run, so that no browser process of an earlier run is reused.
const environment = { ...process.env, WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${debugPort}`, WEBVIEW2_USER_DATA_FOLDER: path.join(temporary, 'webview2') };
const webviewsBefore = powershell(WEBVIEW_QUERY);
// Since runtime 150 an elevated host (a GitHub runner always runs elevated) drops the WEBVIEW2_* variables and
// HKCU; only the HKLM policy survives (MicrosoftEdge/WebView2Feedback#5645). On a runner the smoke writes that
// policy for the program's file name and puts back what was there; on a desktop the variables are enough.
const policyKey = 'HKLM\\Software\\Policies\\Microsoft\\Edge\\WebView2\\AdditionalBrowserArguments';
const policyName = 'mcp-shell-app.exe';
let policyBefore;
let policySet = false;
if (process.env.GITHUB_ACTIONS === 'true') {
  const was = spawnSync(path.join(process.env.SystemRoot, 'System32', 'reg.exe'), ['query', policyKey, '/v', policyName], { encoding: 'utf8', windowsHide: true });
  policyBefore = was.status === 0 ? (was.stdout.match(/REG_SZ\s+(.*)/)?.[1]?.trim() ?? '') : null;
  policySet = spawnSync(path.join(process.env.SystemRoot, 'System32', 'reg.exe'), ['add', policyKey, '/v', policyName, '/t', 'REG_SZ', '/d', `--remote-debugging-port=${debugPort}`, '/f'], { windowsHide: true }).status === 0;
}
delete environment.MCP_TERMINAL_ENV_PATH;
let folder = temporary;
let installed = null;
// What an installation leaves outside its folder, for the current user only.
const reg = (args) => spawnSync(path.join(process.env.SystemRoot, 'System32', 'reg.exe'), args, { encoding: 'utf8', windowsHide: true });
const registered = (key) => reg(['query', key]).status === 0;
const listKey = 'HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\MCP Terminal Shell';
const vendorKey = 'HKCU\\Software\\mcpterminal';
const ownKey = vendorKey + '\\MCP Terminal Shell';
const shortcuts = [path.join(process.env.APPDATA ?? '', 'Microsoft', 'Windows', 'Start Menu', 'Programs', 'MCP Terminal Shell.lnk'), path.join(os.homedir(), 'Desktop', 'MCP Terminal Shell.lnk')];
const [hadOwnKey, hadVendorKey] = installer ? [registered(ownKey), registered(vendorKey)] : [true, true];
function withoutNode() {
  const pathName = Object.keys(environment).find((name) => name.toLowerCase() === 'path') ?? 'Path';
  environment[pathName] = (environment[pathName] ?? '').split(';').filter((entry) => entry && !existsSync(path.join(entry, 'node.exe'))).join(';');
}
if (zip) {
  // The portable ZIP as a user gets it: unpacked into a new folder, settings beside the program, and
  // no Node anywhere on PATH, so the TS server can only run on the node.exe that came in the ZIP.
  const done = spawnSync(path.join(process.env.SystemRoot, 'System32', 'tar.exe'), ['-x', '-f', path.resolve(zip), '-C', temporary], { stdio: 'inherit' });
  if (done.status !== 0) { console.error('smoke: the ZIP did not unpack'); process.exit(1); }
  const unpacked = path.join(temporary, 'MCP Terminal Shell');
  program = path.join(unpacked, 'mcp-shell-app.exe');
  folder = path.join(unpacked, 'MCP Terminal Data');
  for (const name of Object.keys(environment)) if (/^MCP_SHELL_/i.test(name)) delete environment[name];
  withoutNode();
} else if (installer) {
  // The installer as a user gets it, silently, for the current user, into a folder of this run.
  // The settings stay in the temporary folder so that the user's profile is left as it was.
  if (registered(listKey)) { console.error('smoke: MCP Terminal Shell is already installed for this user; this check does not touch it'); process.exit(1); }
  installed = path.join(temporary, 'Installed');
  const done = spawnSync(path.resolve(installer), ['/S', `/D=${installed}`], { stdio: 'inherit', windowsVerbatimArguments: true });
  program = path.join(installed, 'mcp-shell-app.exe');
  if (done.status !== 0 || !existsSync(program)) { console.error(`smoke: the installer ended with ${done.status}, program present: ${existsSync(program)}`); process.exit(1); }
  folder = path.join(temporary, 'settings');
  await fs.mkdir(folder);
  environment.MCP_SHELL_CONFIG_DIR = folder;
  withoutNode();
} else {
  environment.MCP_SHELL_CONFIG_DIR = folder;
}
// How far the program's start got (MCP_SHELL_TRACE), told when its window never comes.
const tracePath = path.join(temporary, 'start-trace.txt');
environment.MCP_SHELL_TRACE = tracePath;
const start = (extra = []) => spawn(program, [...(rust ? ['--engine=rust'] : []), ...extra], { env: environment, stdio: 'ignore', windowsHide: false });

const report = { program, delivery: zip ? 'portable ZIP' : installer ? 'installer' : 'build', engine: rust ? 'rust' : 'ts', serverPort, checks: {} };
const check = (name, value, pass = Boolean(value)) => { report.checks[name] = { pass, value }; if (!pass) throw new Error(`${name}: ${JSON.stringify(value)}`); };
const app = start();
const exited = new Promise((resolve) => app.once('exit', (code) => resolve(code ?? 'killed')));
let socket;
let inPage;
try {
  const pages = () => fetch(`http://127.0.0.1:${debugPort}/json/list`).then((reply) => reply.json()).then((list) => list.filter((entry) => entry.type === 'page'));
  // A fresh runner starts WebView2 for the first time; 30 s was not always enough there.
  const page = await until('the page of the window', async () => (await pages()).find((entry) => /tauri\.localhost|^tauri:/.test(entry.url)), 90000);
  check('window address', page.url, /tauri/.test(page.url));
  socket = new WebSocket(page.webSocketDebuggerUrl);
  await new Promise((resolve, reject) => { socket.onopen = resolve; socket.onerror = () => reject(new Error('the debugging socket did not open')); });
  const waiting = new Map();
  let seq = 0;
  socket.onmessage = (event) => { const message = JSON.parse(event.data); waiting.get(message.id)?.(message); waiting.delete(message.id); };
  const evaluate = async (expression) => {
    const id = ++seq;
    const answer = new Promise((resolve) => waiting.set(id, resolve));
    socket.send(JSON.stringify({ id, method: 'Runtime.evaluate', params: { expression, awaitPromise: true, returnByValue: true } }));
    const { result, error } = await answer;
    if (error || result.exceptionDetails) throw new Error(`in the page: ${JSON.stringify(error ?? result.exceptionDetails.exception?.description ?? result.exceptionDetails.text)}`);
    return result.result.value;
  };
  inPage = evaluate;

  await until('the interface in the page', () => evaluate(`document.getElementById('root')?.childElementCount > 0`));
  check('interface loaded', await evaluate(`({ title: document.title, api: Object.keys(window.electronAPI ?? {}).length, text: document.body.innerText.length })`), true);
  check('bridge has every method', report.checks['interface loaded'].value.api, report.checks['interface loaded'].value.api === 19);
  const first = await evaluate(`window.electronAPI.getServerStatus()`);
  check('status before start', { state: first.state, port: first.port }, first.state === 'offline' && first.port === 31100);
  const config = await evaluate(`window.electronAPI.getConfig()`);
  check('settings are the pilot profile', { PORT: config.PORT, ALLOWED_HOSTS: config.ALLOWED_HOSTS, root: config.FILES_ROOT.startsWith(folder) ? '<temporary folder>' : config.FILES_ROOT }, config.PORT === '31100' && config.FILES_ROOT.startsWith(folder));
  check('settings saved', await evaluate(`window.electronAPI.saveConfig({ PORT: '${serverPort}', ALLOWED_HOSTS: 'localhost:${serverPort};127.0.0.1:${serverPort}' })`), true);
  await evaluate(`(window.__seen = { logs: [], states: [], snapshots: 0 }, window.electronAPI.onLog((entry) => window.__seen.logs.push(entry.message)), window.electronAPI.onStatusChange((status) => window.__seen.states.push(status.state)), window.electronAPI.onMonitoring(() => window.__seen.snapshots++), true)`);
  check('start accepted', await evaluate(`window.electronAPI.startServer()`), true);
  await until('server:ready in the page', () => evaluate(`window.__seen.states.includes('running')`), 40000);
  const health = await fetch(`http://127.0.0.1:${serverPort}/health`);
  check('/health', { status: health.status, body: (await health.text()).slice(0, 200) }, health.status === 200);
  await until('a monitor snapshot in the page', () => evaluate(`window.__seen.snapshots > 0`), 15000);
  const seen = await evaluate(`window.__seen`);
  check('events reached the page', { states: seen.states, snapshots: seen.snapshots, engine: seen.logs.find((line) => line.startsWith('Server: ')) ?? null, logs: seen.logs.length }, seen.states.includes('starting') && seen.logs.some((line) => line.startsWith('Server: ')));
  if (zip || installer) {
    const line = seen.logs.find((entry) => entry.startsWith('Server: ')) ?? '';
    const shipped = path.join(path.dirname(program), 'server', rust ? 'mcp-terminal-server.exe' : 'node.exe');
    check('the server is the one from the delivery, no Node on PATH', { line: line.replace(temporary, '<temporary>'), nodeOnPath: false }, line.toLowerCase().includes(shipped.toLowerCase()));
  }

  // R2c in the window: one authorized stateless request from outside, then what the block shows.
  // The key stays in this process and is never printed.
  const key = await evaluate(`window.electronAPI.getConfig().then((config) => config.MCP_API_KEY)`);
  const call = await fetch(`http://127.0.0.1:${serverPort}/mcp`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json', Accept: 'application/json, text/event-stream', Authorization: `Bearer ${key}` },
    body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'tools/list', params: {} }),
  });
  check('an authorized MCP request from outside', call.status, call.status === 200);
  const block = () => evaluate(`(() => { const block = document.querySelector('.presence-block'); return block && { rows: [...block.querySelectorAll('.client-row .presence-status')].map((status) => status.dataset.status), note: Boolean(block.querySelector('.client-empty strong')), text: block.innerText.replace(/\\s+/g, ' ').slice(0, 300) }; })()`);
  const shown = rust
    ? await until('the caller in the block', async () => { const found = await block(); return found?.rows.includes('seen') ? found : null; }, 8000)
    : await until('the block without data', async () => { const found = await block(); return found?.note && !found.rows.length ? found : null; }, 8000);
  check(rust ? 'who is connected: the Rust server reports the caller' : 'who is connected: no data from the TS server, nothing invented', shown, true);

  const second = start();
  const secondCode = await Promise.race([new Promise((resolve) => second.once('exit', (code) => resolve(code))), delay(15000, 'still running')]);
  if (secondCode === 'still running') second.kill();
  check('second start ends and makes no second window', { exit: secondCode, pages: (await pages()).length }, secondCode !== 'still running' && (await pages()).length === 1);

  await evaluate(`(window.electronAPI.closeWindow(), true)`);
  const code = await Promise.race([exited, delay(15000, 'still running')]);
  check('closing the window ends the program', code, code === 0);
  check('the port is free after the exit', await portOpen(serverPort), !(await portOpen(serverPort)));
  report.pass = true;
} catch (error) {
  report.pass = false;
  report.error = error.message;
  // What the window's log said last: the reason is usually there.
  report.lastLog = await Promise.race([inPage?.(`(window.__seen?.logs ?? []).slice(-12).map((line) => String(line).slice(0, 240))`), delay(3000, null)]).catch(() => null) ?? null;
  // When no page came: did the program end, and what did WebView2's debugging port offer.
  report.appExit = app.exitCode ?? app.signalCode ?? 'running';
  // Whether WebView2 opened a debugging port at all: Chromium writes DevToolsActivePort into its
  // profile, and its processes carry the switch they were given.
  report.devTools = await findDevTools([folder, webviewData, temporary].filter(Boolean));
  report.webviews = powershell(WEBVIEW_QUERY);
  report.webviewsBefore = webviewsBefore;
  report.webviewRuntime = powershell(RUNTIME_QUERY);
  report.policy = process.env.GITHUB_ACTIONS === 'true' ? (policySet ? 'HKLM set' : 'HKLM not set') : 'not used';
  report.startTrace = await fs.readFile(tracePath, 'utf8').then((text) => text.trim().split(/\r?\n/).join(' > ')).catch(() => 'no trace');
  report.targets = await fetch(`http://127.0.0.1:${debugPort}/json/list`).then((reply) => reply.json()).then((list) => list.map((entry) => `${entry.type}:${String(entry.url).slice(0, 80)}`)).catch((failure) => `no debugging port: ${failure.message}`);
} finally {
  try { socket?.close(); } catch { /* already closed */ }
  if (policySet) {
    const regExe = path.join(process.env.SystemRoot, 'System32', 'reg.exe');
    if (policyBefore === null) spawnSync(regExe, ['delete', policyKey, '/v', policyName, '/f'], { windowsHide: true });
    else spawnSync(regExe, ['add', policyKey, '/v', policyName, '/t', 'REG_SZ', '/d', policyBefore, '/f'], { windowsHide: true });
  }
  if (app.exitCode === null) { app.kill(); await Promise.race([exited, delay(5000)]); }
  await delay(500);
  if (installed) {
    // The uninstaller copies itself aside and returns at once: wait until the program is gone.
    const uninstaller = path.join(installed, 'uninstall.exe');
    if (existsSync(uninstaller)) spawnSync(uninstaller, ['/S'], { stdio: 'ignore' });
    const left = () => ({ program: existsSync(program), listed: registered(listKey), startMenu: existsSync(shortcuts[0]), desktop: existsSync(shortcuts[1]) });
    const gone = await until('everything removed', async () => Object.values(left()).every((present) => !present), 90000).then(() => true).catch(() => false);
    report.checks['the uninstaller removes the program, its shortcuts and its entry among the programs'] = { pass: gone, value: left() };
    if (!gone) { report.pass = false; report.error ??= 'the uninstaller left something'; }
    // The uninstaller keeps the key with the last folder of the installation. If this run made it, this run removes it.
    if (!hadOwnKey && registered(ownKey)) { reg(['delete', ownKey, '/f']); report.keptByUninstaller = ownKey; }
    if (!hadVendorKey && registered(vendorKey) && reg(['query', vendorKey]).stdout.trim().split(/\r?\n/).length <= 1) reg(['delete', vendorKey, '/f']);
  }
  await fs.rm(temporary, { recursive: true, force: true, maxRetries: 10, retryDelay: 300 }).catch((error) => { report.leftover = `${temporary}: ${error.message}`; });
  if (!hadWebviewData) await fs.rm(webviewData, { recursive: true, force: true, maxRetries: 10, retryDelay: 300 }).catch(() => {});
}
console.log(JSON.stringify(report, null, 1));
// On GitHub Actions the outcome is also said on the page of the run, which needs no sign-in.
if (process.env.GITHUB_ACTIONS) {
  const passed = Object.values(report.checks).filter((entry) => entry.pass).length;
  const about = `${report.delivery}, ${report.engine}: ${passed} of ${Object.keys(report.checks).length} checks`;
  console.log(report.pass ? `::notice title=shell smoke::${about}` : `::error title=shell smoke::${about}; ${report.error}; program ${report.appExit}; start ${report.startTrace}; devtools ${report.devTools}; webviews ${report.webviews} (before ${report.webviewsBefore}, runtime ${report.webviewRuntime}, policy ${report.policy}); targets ${JSON.stringify(report.targets ?? null).slice(0, 300)}; ${(report.lastLog ?? []).join(' | ').replace(/\s+/g, ' ').slice(0, 600)}`);
}
process.exit(report.pass ? 0 : 1);
