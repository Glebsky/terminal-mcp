// SPEC-021-rooms-2 FR-10 / AC7: the SWARM setting is one of the saved settings, off by default, on or off
// only, and the shell's Rust manager treats it exactly like the Electron manager.
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { ServerManager } from '../../dist-desktop/main/server-manager.js';
import { rustManager } from './_harness.mjs';
import { golden } from './_golden.mjs';

const recorded = golden('swarm-config');

const KEY = 'a'.repeat(64);
const seed = (dir, extra = []) => [
  '# kept comment',
  `MCP_API_KEY=${KEY}`,
  'PORT=3100',
  'HOST=127.0.0.1',
  'ALLOWED_HOSTS=localhost:3100;127.0.0.1:3100',
  `FILES_ROOT=${path.join(dir, 'workspace')}`,
  ...extra,
  '',
].join('\n');

const MAKERS = {
  electron: async (dir) => Object.assign(new ServerManager(dir, dir), { close: async () => {} }),
  shell: (dir) => rustManager(dir, dir),
};

async function both(t, extra = []) {
  const old = process.env.MCP_TERMINAL_ENV_PATH;
  delete process.env.MCP_TERMINAL_ENV_PATH;
  const made = {};
  for (const kind of Object.keys(MAKERS)) {
    const dir = await fs.mkdtemp(path.join(os.tmpdir(), `fr10-swarm-${kind}-`));
    await fs.writeFile(path.join(dir, '.env'), seed(dir, extra));
    made[kind] = { dir, manager: await MAKERS[kind](dir) };
  }
  t.after(async () => {
    if (old === undefined) delete process.env.MCP_TERMINAL_ENV_PATH; else process.env.MCP_TERMINAL_ENV_PATH = old;
    for (const { dir, manager } of Object.values(made)) {
      await manager.close();
      await fs.rm(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
    }
  });
  return made;
}

const envFile = async (dir) => (await fs.readFile(path.join(dir, '.env'), 'utf8')).split(dir).join('<DIR>');
const outcome = async (fn) => { try { return { value: await fn() }; } catch (error) { return { error: error.message }; } };

/** Runs `step` on both managers and returns what each left behind; the two must be equal. */
async function onBoth(t, extra, step) {
  const made = await both(t, extra);
  const seen = {};
  for (const [kind, { dir, manager }] of Object.entries(made)) {
    await manager.getEnvConfig();
    const result = await step(manager, dir);
    seen[kind] = { result, file: await envFile(dir), read: (await outcome(() => manager.getEnvConfig())).value?.SWARM };
  }
  assert.deepEqual(seen.shell, seen.electron);
  recorded.check(t, { shell: seen.shell, reference: seen.electron });
  return seen.electron;
}

test('the swarm is off by default', async (t) => {
  const made = await both(t);
  for (const [kind, { manager }] of Object.entries(made)) {
    assert.equal((await manager.getEnvConfig()).SWARM, 'off', `${kind}: SWARM before anything is saved`);
  }
});

test('SWARM=on is saved, written and read back', async (t) => {
  const seen = await onBoth(t, [], async (manager) => (await manager.saveEnvConfig({ SWARM: 'on' })).success);
  assert.equal(seen.result, true);
  assert.equal(seen.read, 'on');
  assert.match(seen.file, /^SWARM=['"`]on['"`]$/m);
});

test('SWARM is normalised: capitals and spaces, an empty value is off', async (t) => {
  const loud = await onBoth(t, [], async (manager) => (await manager.saveEnvConfig({ SWARM: ' ON ' })).success);
  assert.equal(loud.read, 'on');
  const empty = await onBoth(t, ['SWARM=on'], async (manager) => (await manager.saveEnvConfig({ SWARM: '' })).success);
  assert.equal(empty.read, 'off');
});

test('a value other than on and off is refused and nothing is written', async (t) => {
  const seen = await onBoth(t, [], async (manager) => (await manager.saveEnvConfig({ SWARM: 'maybe' })).success);
  assert.equal(seen.result, false);
  assert.doesNotMatch(seen.file, /SWARM=/);
});

test('SWARM written by hand is read as it is and survives the save of another setting', async (t) => {
  const seen = await onBoth(t, ['SWARM=on'], async (manager) => (await manager.saveEnvConfig({ PORT: '31234' })).success);
  assert.equal(seen.result, true);
  assert.equal(seen.read, 'on');
  assert.match(seen.file, /^SWARM=['"`]on['"`]$/m);
});

// The rooms need the named tokens: the panel's switch writes ACCESS_TOKENS=on together with SWARM=on, or the server
// would stop at start with "SWARM=on needs ACCESS_TOKENS=on".
test('ACCESS_TOKENS is off by default, on or off only, normalised, and written by a save', async (t) => {
  const made = await both(t);
  for (const [kind, { manager }] of Object.entries(made)) {
    assert.equal((await manager.getEnvConfig()).ACCESS_TOKENS, 'off', `${kind}: ACCESS_TOKENS before anything is saved`);
  }
  const on = await onBoth(t, [], (manager) => manager.saveEnvConfig({ ACCESS_TOKENS: ' ON ', SWARM: 'on' }));
  assert.equal(on.result.success, true);
  assert.match(on.file, /^ACCESS_TOKENS=['"`]?on['"`]?$/m);
  const empty = await onBoth(t, ['ACCESS_TOKENS=on'], (manager) => manager.saveEnvConfig({ ACCESS_TOKENS: '' }));
  assert.match(empty.file, /^ACCESS_TOKENS=['"`]?off['"`]?$/m);
  const bad = await onBoth(t, [], (manager) => manager.saveEnvConfig({ ACCESS_TOKENS: 'yes' }));
  assert.equal(bad.result.success, false);
  assert.doesNotMatch(bad.file, /ACCESS_TOKENS=/);
});

test('ACCESS_TOKENS written by hand is read as it is and survives the save of another setting', async (t) => {
  const seen = await onBoth(t, ['ACCESS_TOKENS=on'], (manager) => manager.saveEnvConfig({ PORT: '3101' }));
  assert.equal(seen.result.success, true);
  assert.match(seen.file, /^ACCESS_TOKENS=['"`]?on['"`]?$/m);
});
