// SPEC-012 AC2: shell/app/bridge.js gives the unchanged React interface the window.electronAPI it was written
// for. The script runs here in a bare context with a stand-in for the globals Tauri injects into the page.
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs/promises';
import vm from 'node:vm';

const source = await fs.readFile(new URL('../../shell/app/bridge.js', import.meta.url), 'utf8');

function members(text, start) {
  const from = text.indexOf(start);
  assert.ok(from >= 0, `${start} not found`);
  const body = text.slice(from + start.length, text.indexOf('\n}', from));
  return [...body.matchAll(/^\s{2}(\w+):/gm)].map((m) => m[1]).sort();
}

function load(replies = {}) {
  const calls = [];
  const listeners = new Map();
  const unlistened = [];
  const handlers = {};
  let releaseListen = () => {};
  const gate = { hold: false };
  const window = {
    __TAURI__: {
      core: { invoke: async (cmd, args) => { calls.push([cmd, args ?? null]); return replies[cmd]; } },
      event: {
        listen: (name, handler) => {
          listeners.set(name, handler);
          const done = () => () => { unlistened.push(name); listeners.delete(name); };
          if (!gate.hold) return Promise.resolve(done());
          return new Promise((resolve) => { releaseListen = () => resolve(done()); });
        },
      },
    },
  };
  const document = { addEventListener: (type, handler) => { handlers[type] = handler; } };
  vm.runInContext(source, vm.createContext({ window, document, crypto: globalThis.crypto, Date, Promise, console }));
  return { api: window.electronAPI, calls, listeners, unlistened, handlers, gate, release: () => releaseListen() };
}

const element = (...path) => ({ closest: (selector) => (path.includes(selector.slice(1)) ? {} : null) });
const settle = () => new Promise((resolve) => setImmediate(resolve));

test('the bridge has exactly the methods of ElectronAPI and of the Electron preload', async () => {
  const types = members(await fs.readFile(new URL('../../desktop/src/types.ts', import.meta.url), 'utf8'), 'export interface ElectronAPI {');
  const preload = members(await fs.readFile(new URL('../../desktop/src/main/preload.ts', import.meta.url), 'utf8'), 'const api: ElectronAPI = {');
  assert.deepEqual(preload, types);
  assert.deepEqual(Object.keys(load().api).sort(), types);
});

test('every method goes to its own shell command with its arguments', async () => {
  const { api, calls } = load({ server_start: { success: true }, config_get: { PORT: '31100' }, dialog_select_folder: null, token_generate: 'f'.repeat(64) });
  assert.deepEqual(await api.startServer(), { success: true });
  await api.stopServer();
  await api.restartServer();
  await api.getServerStatus();
  assert.deepEqual(await api.getConfig(), { PORT: '31100' });
  await api.saveConfig({ PORT: '31101' });
  assert.equal(await api.selectFolder(), null);
  assert.equal(await api.generateToken(), 'f'.repeat(64));
  await api.clearLogs();
  await api.setMonitoring(false);
  assert.equal(api.minimizeWindow(), undefined);
  assert.equal(api.maximizeWindow(), undefined);
  assert.equal(api.hideToTray(), undefined);
  assert.equal(api.closeWindow(), undefined);
  assert.equal(api.exitApp(), undefined);
  assert.equal(api.openExternal('https://example.invalid/'), undefined);
  await settle();
  // The arguments are objects of the script's own context; only their content is compared.
  assert.deepEqual(JSON.parse(JSON.stringify(calls)), [
    ['server_start', null], ['server_stop', null], ['server_restart', null], ['server_status', null],
    ['config_get', null], ['config_save', { config: { PORT: '31101' } }], ['dialog_select_folder', null],
    ['token_generate', null], ['logs_clear', null], ['monitor_set', { enabled: false }],
    ['window_minimize', null], ['window_toggle_maximize', null], ['window_hide_to_tray', null],
    ['window_close', null], ['app_quit', null], ['open_external', { url: 'https://example.invalid/' }],
  ]);
});

test('subscriptions deliver events, give log entries an id and a time, and stop after unsubscribing', async () => {
  const { api, listeners, unlistened } = load();
  const logs = [], states = [], snapshots = [];
  const offLog = api.onLog((entry) => logs.push(entry));
  const offStatus = api.onStatusChange((status) => states.push(status));
  const offMonitor = api.onMonitoring((snapshot) => snapshots.push(snapshot));
  await settle();
  // The bridge's own panels (SPEC-013, 014, 015, 017, 021) listen from the start; the interface adds its three.
  const own = ['approval:event', 'clients:open', 'history:event', 'history:open', 'room:event', 'rooms:open', 'token:event', 'tokens:open'];
  assert.deepEqual([...listeners.keys()].sort(), [...own, 'log:entry', 'monitor:snapshot', 'server:status-change'].sort());
  listeners.get('log:entry')({ payload: { type: 'info', message: 'hello' } });
  listeners.get('server:status-change')({ payload: { state: 'running' } });
  listeners.get('monitor:snapshot')({ payload: { sampledAt: 1 } });
  assert.equal(logs.length, 1);
  assert.equal(logs[0].message, 'hello');
  assert.equal(logs[0].type, 'info');
  assert.match(logs[0].id, /^[0-9a-f-]{36}$/);
  assert.match(logs[0].timestamp, /^\d{2}:\d{2}:\d{2}$/);
  assert.deepEqual(states, [{ state: 'running' }]);
  assert.deepEqual(snapshots, [{ sampledAt: 1 }]);
  const handler = listeners.get('log:entry');
  offLog(); offStatus(); offMonitor();
  await settle();
  handler({ payload: { type: 'info', message: 'late' } });
  assert.equal(logs.length, 1);
  assert.deepEqual(unlistened.sort(), ['log:entry', 'monitor:snapshot', 'server:status-change']);
});

test('unsubscribing before the listener is registered still stops the events and releases the listener', async () => {
  const loaded = load();
  loaded.gate.hold = true;
  const logs = [];
  const off = loaded.api.onLog((entry) => logs.push(entry));
  const handler = loaded.listeners.get('log:entry');
  off();
  handler({ payload: { type: 'info', message: 'too early' } });
  loaded.release();
  await settle();
  assert.deepEqual(logs, []);
  assert.deepEqual(loaded.unlistened, ['log:entry']);
});

test('the title bar drags the window and a double click maximises it, but not from controls', async () => {
  const { handlers, calls } = load();
  assert.equal(typeof handlers.mousedown, 'function');
  handlers.mousedown({ button: 0, detail: 1, target: element('drag-region') });
  handlers.mousedown({ button: 0, detail: 2, target: element('drag-region') });
  handlers.mousedown({ button: 0, detail: 1, target: element('no-drag', 'drag-region') });
  handlers.mousedown({ button: 2, detail: 1, target: element('drag-region') });
  handlers.mousedown({ button: 0, detail: 1, target: element('dashboard') });
  handlers.mousedown({ button: 0, detail: 1, target: {} });
  await settle();
  assert.deepEqual(calls, [['window_start_drag', null], ['window_toggle_maximize', null]]);
});
