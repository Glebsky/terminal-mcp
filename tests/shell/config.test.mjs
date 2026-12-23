// SPEC-012 AC4: the shell's Rust manager reads, checks and saves .env exactly like the Electron manager.
// Every case runs on both, each in its own temporary folder seeded with the same file; the answers and
// the files left on disk must be equal once the folder name is replaced by <DIR>.
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { ServerManager } from '../../dist-desktop/main/server-manager.js';
import { rustManager } from './_harness.mjs';
import { golden } from './_golden.mjs';

const recorded = golden('config');

const ACK = 'I_UNDERSTAND_ANYONE_CAN_CONTROL_THIS_PC';
const KEY = 'a'.repeat(64);
const seed = (dir) => [
  '# kept comment',
  'CUSTOM_SETTING=keep me',
  `MCP_API_KEY=${KEY}`,
  'PORT=3100',
  'HOST=127.0.0.1',
  'ALLOWED_HOSTS=localhost:3100;127.0.0.1:3100',
  `FILES_ROOT=${path.join(dir, 'workspace')}`,
  '',
].join('\n');

const SAVES = [
  ['nothing changed', {}],
  ['port', { PORT: '31234' }],
  ['auth methods are normalised', { AUTH_METHODS: ' Bearer, query ' }],
  ['unknown auth method', { AUTH_METHODS: 'kerberos' }],
  ['short bearer key', { MCP_API_KEY: 'short' }],
  ['bearer key of 31 letters and one astral character', { MCP_API_KEY: 'k'.repeat(30) + '\u{1F600}' }],
  ['basic without a login', { AUTH_METHODS: 'basic', BASIC_AUTH_USER: ' ', BASIC_AUTH_PASSWORD: 'long-enough-pass' }],
  ['basic login with a colon', { AUTH_METHODS: 'basic', BASIC_AUTH_USER: 'a:b', BASIC_AUTH_PASSWORD: 'long-enough-pass' }],
  ['basic short password', { AUTH_METHODS: 'basic', BASIC_AUTH_USER: 'owner', BASIC_AUTH_PASSWORD: 'short' }],
  ['basic accepted', { AUTH_METHODS: 'basic', BASIC_AUTH_USER: 'owner', BASIC_AUTH_PASSWORD: 'long-enough-pass' }],
  ['none without the acknowledgement', { AUTH_METHODS: 'none' }],
  ['none with the acknowledgement', { AUTH_METHODS: 'none', ALLOW_NO_AUTH: ACK }],
  ['acknowledgement cleared without none', { ALLOW_NO_AUTH: ACK }],
  ['port zero', { PORT: '0' }],
  ['port too big', { PORT: '65536' }],
  ['port with letters', { PORT: '31a' }],
  ['port with many leading zeros', { PORT: '00000000000000000000080' }],
  ['limit zero', { COMMAND_TIMEOUT_MS: '0000' }],
  ['limit as text', { MAX_FILE_BYTES: 'ten' }],
  ['huge limit', { MAX_OUTPUT_BYTES: '9'.repeat(40) }],
  ['cloudflare mode', { CLOUDFLARE_MODE: 'other' }],
  ['tunnel provider', { TUNNEL_PROVIDER: 'frp' }],
  ['tunnel provider in capitals', { TUNNEL_PROVIDER: 'Ngrok' }],
  ['ngrok enabled follows the provider', { TUNNEL_PROVIDER: 'ngrok' }],
  ['line break', { HOST: '127.0.0.1\nX=1' }],
  ['line break in an unknown key', { EXTRA: 'a\rb' }],
  ['unknown key that is not text', { EXTRA: 5 }],
  ['known key that is not text', { PORT: 3100 }],
  ['wildcard host', { ALLOWED_HOSTS: 'localhost:3100; * ' }],
  ['full access empty', { FULL_ACCESS: '' }],
  ['full access yes', { FULL_ACCESS: 'yes' }],
  ['full access true', { FULL_ACCESS: 'true' }],
  ['files root is a drive', { FILES_ROOT: 'C:\\' }],
  ['files root is the root of the current drive', { FILES_ROOT: ' / ' }],
  ['files root relative', { FILES_ROOT: 'sub dir' }],
  ['disabled tools normalised', { DISABLED_TOOLS: 'File_Read, terminal_execute;;' }],
  ['disabled tools with a dash', { DISABLED_TOOLS: 'file-read' }],
  ['all three quotes', { NGROK_DOMAIN: 'a\'b"c`d' }],
  ['single and back quotes', { NGROK_DOMAIN: 'a\'b`c' }],
  ['hash and spaces survive', { NGROK_DOMAIN: '  a # b  ' }],
];

const READS = [
  ['provider from NGROK_ENABLED', 'NGROK_ENABLED=TRUE\n'],
  ['NGROK_TOKEN as the old name', 'NGROK_TOKEN=old-token\n'],
  ['provider in capitals', 'TUNNEL_PROVIDER= Cloudflare \n'],
  ['unknown provider', 'TUNNEL_PROVIDER=frp\n'],
  ['cloudflare mode other than named', 'CLOUDFLARE_MODE=Named\n'],
  ['dotenv syntax', [
    'export EXPORTED=yes',
    'SPACED = around  ',
    'SINGLE=\'it has # no comment\'',
    'DOUBLE="line\\none\\rtwo"',
    'BACK=`back`',
    'INLINE=value # comment',
    'EMPTY=',
    'DUP=first',
    'DUP=second',
    'MULTI="first',
    'second"',
    'COLON: yes',
    'UNTERMINATED=\'open',
    'dotted.name-1=ok',
    '',
  ].join('\r\n')],
];

const MANAGERS = {
  electron: async (dir) => Object.assign(new ServerManager(dir, dir), { close: async () => {} }),
  shell: (dir) => rustManager(dir, dir),
};

async function both(t, content) {
  const old = process.env.MCP_TERMINAL_ENV_PATH;
  delete process.env.MCP_TERMINAL_ENV_PATH;
  const made = {};
  for (const kind of Object.keys(MANAGERS)) {
    const dir = await fs.mkdtemp(path.join(os.tmpdir(), `spec012-config-${kind}-`));
    if (content !== null) await fs.writeFile(path.join(dir, '.env'), typeof content === 'function' ? content(dir) : content);
    made[kind] = { dir, manager: await MANAGERS[kind](dir) };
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

const plain = (value, dir) => JSON.parse(JSON.stringify(value ?? null).split(JSON.stringify(dir).slice(1, -1)).join('<DIR>'));
const outcome = async (fn) => { try { return { value: await fn() }; } catch (error) { return { error: error.message }; } };
const file = async (dir) => (await fs.readFile(path.join(dir, '.env'), 'utf8')).split(dir).join('<DIR>');

for (const [name, change] of SAVES) {
  test(`save: ${name}`, async (t) => {
    const made = await both(t, seed);
    const seen = {};
    for (const [kind, { dir, manager }] of Object.entries(made)) {
      await manager.getEnvConfig();
      const saved = await outcome(() => manager.saveEnvConfig(change));
      seen[kind] = { saved: plain(saved, dir), file: await file(dir), read: plain(await outcome(() => manager.getEnvConfig()), dir) };
    }
    assert.deepEqual(seen.shell, seen.electron);
    recorded.check(t, { shell: seen.shell, reference: seen.electron });
  });
}

for (const [name, content] of READS) {
  test(`read: ${name}`, async (t) => {
    const made = await both(t, content);
    const seen = {};
    for (const [kind, { dir, manager }] of Object.entries(made)) seen[kind] = plain(await outcome(() => manager.getEnvConfig()), dir);
    assert.deepEqual(seen.shell, seen.electron);
    recorded.check(t, { shell: seen.shell, reference: seen.electron });
  });
}

test('a missing .env is created with the same keys, a fresh key and the workspace folder', async (t) => {
  const made = await both(t, null);
  const seen = {};
  for (const [kind, { dir, manager }] of Object.entries(made)) {
    const config = await manager.getEnvConfig();
    const text = await file(dir);
    assert.match(config.MCP_API_KEY, /^[0-9a-f]{64}$/);
    await fs.access(path.join(dir, 'workspace'));
    seen[kind] = { config: plain({ ...config, MCP_API_KEY: '<KEY>' }, dir), file: text.replace(/^MCP_API_KEY=[0-9a-f]{64}$/m, 'MCP_API_KEY=<KEY>') };
  }
  assert.deepEqual(seen.shell, seen.electron);
    recorded.check(t, { shell: seen.shell, reference: seen.electron });
});

test('the status after reading the settings agrees', async (t) => {
  const made = await both(t, (dir) => seed(dir) + 'PORT=31a\nNGROK_DOMAIN=example.invalid\nTUNNEL_PROVIDER=ngrok\nFULL_ACCESS=true\n');
  const seen = {};
  // The Electron manager reads its settings once more right after construction, without a promise to wait for.
  await new Promise((resolve) => setTimeout(resolve, 300));
  for (const [kind, { dir, manager }] of Object.entries(made)) {
    assert.equal((await manager.saveEnvConfig({})).success, false, 'a port of 31a must be refused');
    seen[kind] = plain(manager.getStatus(), dir);
  }
  assert.deepEqual(seen.shell, seen.electron);
    recorded.check(t, { shell: seen.shell, reference: seen.electron });
});
