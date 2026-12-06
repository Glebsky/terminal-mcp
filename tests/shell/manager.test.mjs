// SPEC-012 AC3: the shell's Rust manager and the Electron manager (the reference) run one test body each
// against the same child, which has no IPC channel and speaks only contracts/control.md over stdio.
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { ServerManager } from '../../dist-desktop/main/server-manager.js';
import { rustManager } from './_harness.mjs';

const MANAGERS = {
  electron: async (root) => Object.assign(new ServerManager(root, root), { close: async () => {} }),
  shell: (root) => rustManager(root, root),
};

// The child of tests/desktop-control.test.mjs: documented line frames only, exits on shutdown.
const lineServer = String.raw`
const { createInterface } = require('node:readline');
if (process.send || process.env.MCP_CONTROL !== 'stdio') process.exit(42);
const event = e => process.stdout.write('[CTL] ' + JSON.stringify(e) + '\n');
let boot = true;
createInterface({ input: process.stdin, crlfDelay: Infinity }).on('line', raw => {
  const msg = JSON.parse(raw);
  if (msg.type === 'shutdown') return process.stdout.write('fixture graceful shutdown\n', () => process.exit(0));
  if (msg.type !== 'monitor:set') return;
  if (boot) {
    boot = false;
    if (msg.enabled !== false) process.exit(43);
    process.stdout.write('[CTL] not-json\n[CTL] {"type":"future:v2"}\n');
    process.stdout.write('[CT');
    setImmediate(() => {
      process.stdout.write('L] {"type":"server:ready"}\r\n');
      event({ type:'tunnel:status',provider:'cloudflare',state:'unverified',url:'https://fixture.invalid' });
      process.stdout.write('[AUDIT] stamp | file_read | fixture\n');
    });
  } else if (msg.enabled) {
    event({type:'monitor:snapshot',snapshot:{received:1,sent:2,totalReceived:1,totalSent:2,totalRequests:1,activeRequests:0,activeSse:0,activeHttp:0,recentClients:[],operations:[],sampledAt:123}});
  }
});`;

// Answers shutdown, so that only the case that needs it waits for the forced stop.
const quits = String.raw`require('node:readline').createInterface({input:process.stdin}).on('line',s=>{if(JSON.parse(s).type==='shutdown')process.exit(0)});`;

async function until(fn, label, tries = 240) {
  for (let i = 0; i < tries; i++) { if (fn()) return; await delay(25); }
  assert.fail(`Did not observe ${label}`);
}

async function fixture(t, kind, program) {
  // A developer's own settings must never become a fixture.
  const old = process.env.MCP_TERMINAL_ENV_PATH;
  delete process.env.MCP_TERMINAL_ENV_PATH;
  const root = await fs.mkdtemp(path.join(os.tmpdir(), `spec012-${kind}-`));
  const dir = path.join(root, 'dist');
  await fs.mkdir(dir);
  await fs.writeFile(path.join(dir, 'index.js'), program);
  await fs.writeFile(path.join(root, 'package.json'), '{"type":"commonjs"}');
  const manager = await MANAGERS[kind](root);
  const logs = [], states = [], snapshots = [];
  manager.setCallbacks((entry) => logs.push(entry), (state) => states.push(state));
  manager.setMonitorCallback((snapshot) => snapshots.push(snapshot));
  t.after(async () => {
    try { await manager.stop(); await manager.close(); } finally {
      if (old === undefined) delete process.env.MCP_TERMINAL_ENV_PATH; else process.env.MCP_TERMINAL_ENV_PATH = old;
      await fs.rm(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
    }
  });
  await manager.getEnvConfig();
  return { manager, logs, states, snapshots };
}

const alive = (pid) => { try { process.kill(pid, 0); return true; } catch { return false; } };
const text = (entry) => String(entry.raw || entry.message);

for (const kind of Object.keys(MANAGERS)) {
  test(`${kind}: speaks stdio: initial setting, split frames, audit, monitor switch, graceful stop`, async (t) => {
    const { manager, logs, states, snapshots } = await fixture(t, kind, lineServer);
    manager.setMonitoring(false);
    assert.equal((await manager.start()).success, true);
    await until(() => states.some((s) => s.state === 'running'), 'server:ready on stdout');
    assert.ok(states.some((s) => s.state === 'starting'));
    await until(() => states.some((s) => s.tunnelProvider === 'cloudflare' && s.tunnelState === 'unverified' && s.tunnelUrl === 'https://fixture.invalid'), 'tunnel status');
    await until(() => logs.some((l) => l.type === 'audit' && l.category === 'file'), 'ordinary audit line');
    manager.setMonitoring(true);
    await until(() => snapshots.some((s) => s.sampledAt === 123), 'monitor snapshot');
    await manager.stop();
    assert.equal(manager.getStatus().state, 'offline');
    assert.ok(logs.some((l) => l.message.includes('fixture graceful shutdown')));
    assert.ok(!logs.some((l) => text(l).includes('[CTL]')));
  });

  test(`${kind}: keeps the busy-port explanation after the child exits`, async (t) => {
    const { manager, logs } = await fixture(t, kind, `process.stdout.write('[CTL] '+JSON.stringify({type:'server:error',code:'EADDRINUSE',port:31415,message:'test'})+'\\n',()=>process.exit(1))`);
    assert.equal((await manager.start()).success, true);
    await until(() => logs.some((l) => l.message.includes('exit code: 1')), 'child exit');
    assert.equal(manager.getStatus().state, 'error');
    assert.match(manager.getStatus().error, /31415.*already in use/i);
  });

  test(`${kind}: retains a large control frame split across stdout chunks without logging its tail`, async (t) => {
    const program = String.raw`
      const ops=Array.from({length:1100},(_,i)=>({operation:'long-fixture-operation-'+i+'x'.repeat(60),received:1,sent:2}));
      const snap={received:1,sent:2,totalReceived:1,totalSent:2,totalRequests:1,activeRequests:0,activeHttp:0,activeSse:0,recentClients:[],operations:ops,sampledAt:456};
      const frame='[CTL] '+JSON.stringify({type:'monitor:snapshot',snapshot:snap})+'\n';
      process.stdout.write(frame.slice(0,80000),()=>setTimeout(()=>process.stdout.write(frame.slice(80000)),75));
      ${quits}`;
    const { manager, snapshots, logs } = await fixture(t, kind, program);
    assert.equal((await manager.start()).success, true);
    await until(() => snapshots.some((s) => s.sampledAt === 456 && s.operations.length === 1100), 'complete large monitor frame');
    assert.ok(!logs.some((l) => text(l).includes('long-fixture-operation')));
  });

  test(`${kind}: drops a frame over 2 Mi UTF-16 units through its newline and reads the next frame`, async (t) => {
    const program = String.raw`
      const snap={received:0,sent:0,totalReceived:0,totalSent:0,totalRequests:0,activeRequests:0,activeSse:0,activeHttp:0,recentClients:[],operations:[{operation:'over-limit-'+'y'.repeat(2*1024*1024),received:0,sent:0}],sampledAt:789};
      const big='[CTL] '+JSON.stringify({type:'monitor:snapshot',snapshot:snap})+'\n';
      let at=0;
      const step=()=>{ if(at<big.length){ const part=big.slice(at,at+65536); at+=65536; process.stdout.write(part,step); } else process.stdout.write('[CTL] {"type":"server:ready"}\n'); };
      step();
      ${quits}`;
    const { manager, snapshots, states, logs } = await fixture(t, kind, program);
    assert.equal((await manager.start()).success, true);
    await until(() => states.some((s) => s.state === 'running'), 'the frame after the dropped one');
    assert.ok(!snapshots.some((s) => s.sampledAt === 789));
    assert.ok(!logs.some((l) => text(l).includes('over-limit')));
  });

  test(`${kind}: counts the frame limit in UTF-16 units, not bytes`, async (t) => {
    // 1.2 Mi Cyrillic letters are 2.4 MiB of UTF-8 but 1.2 Mi UTF-16 units: under the limit.
    const program = String.raw`
      const snap={received:0,sent:0,totalReceived:0,totalSent:0,totalRequests:0,activeRequests:0,activeSse:0,activeHttp:0,recentClients:[],operations:[{operation:'\u044f'.repeat(1258291),received:0,sent:0}],sampledAt:790};
      const frame='[CTL] '+JSON.stringify({type:'monitor:snapshot',snapshot:snap})+'\n';
      const bytes=Buffer.from(frame,'utf8');
      let at=0;
      const step=()=>{ if(at<bytes.length){ const part=bytes.subarray(at,at+65535); at+=65535; process.stdout.write(part,step); } };
      step();
      ${quits}`;
    const { manager, snapshots } = await fixture(t, kind, program);
    assert.equal((await manager.start()).success, true);
    await until(() => snapshots.some((s) => s.sampledAt === 790), 'a frame of 2.4 MiB UTF-8 under the UTF-16 limit');
    assert.equal(snapshots.find((s) => s.sampledAt === 790).operations[0].operation, '\u044f'.repeat(1258291));
  });

  test(`${kind}: keeps the lines of one stderr chunk in one entry`, async (t) => {
    const program = `process.stderr.write('first problem\\nsecond problem\\n');${quits}`;
    const { manager, logs } = await fixture(t, kind, program);
    assert.equal((await manager.start()).success, true);
    await until(() => logs.some((l) => l.message.includes('second problem')), 'the stderr entry');
    const entries = logs.filter((l) => l.message.includes('problem'));
    assert.deepEqual(entries.map((l) => [l.type, l.message]), [['error', 'first problem\nsecond problem']]);
  });

  test(`${kind}: stops a child that ignores shutdown by ending its whole process tree`, async (t) => {
    const program = String.raw`
      const { spawn } = require('node:child_process');
      const grandchild = spawn(process.execPath, ['-e', 'setInterval(()=>{},1000)'], { stdio: 'ignore' });
      process.stdout.write('pids ' + process.pid + ' ' + grandchild.pid + '\n');
      require('node:readline').createInterface({input:process.stdin}).on('line',()=>{});
      setInterval(()=>{},1000);`;
    const { manager, logs } = await fixture(t, kind, program);
    assert.equal((await manager.start()).success, true);
    await until(() => logs.some((l) => /^pids \d+ \d+/.test(l.message)), 'the pids of the child and its child');
    const pids = logs.find((l) => /^pids \d+ \d+/.test(l.message)).message.split(' ').slice(1).map(Number);
    const started = Date.now();
    await manager.stop();
    assert.ok(Date.now() - started < 8000, 'the forced stop took too long');
    assert.equal(manager.getStatus().state, 'offline');
    assert.ok(logs.some((l) => l.message === 'Graceful stop timed out, forcing termination...'));
    await until(() => pids.every((pid) => !alive(pid)), 'the end of the child and its child');
  });

  test(`${kind}: restarts into a new process and never starts two at once`, async (t) => {
    const program = `process.stdout.write('pid '+process.pid+'\\n');${quits}`;
    const { manager, logs } = await fixture(t, kind, program);
    const both = await Promise.all([manager.start(), manager.start()]);
    assert.deepEqual(both.map((r) => r.success), [true, true]);
    await until(() => logs.some((l) => /^pid \d+$/.test(l.message)), 'the first pid');
    await delay(500);
    const first = logs.filter((l) => /^pid \d+$/.test(l.message)).map((l) => l.message);
    assert.equal(first.length, 1, 'two starts at once made two processes');
    assert.equal((await manager.restart()).success, true);
    await until(() => logs.filter((l) => /^pid \d+$/.test(l.message)).length === 2, 'the pid after the restart');
    const pids = new Set(logs.filter((l) => /^pid \d+$/.test(l.message)).map((l) => l.message));
    assert.equal(pids.size, 2);
  });
}

test('both managers classify the same output into the same log entries', async (t) => {
  const program = String.raw`
    const out = [
      '[AUDIT] 2026-12-06T00:00:00Z | file_write | {"path":"a.txt"}',
      '[AUDIT] t | terminal_execute | dir',
      '[AUDIT] t | workspace_set_cwd | x',
      '[AUDIT] no separators here',
      'MCP Terminal listening on http://127.0.0.1:1',
      '[MCP] session opened',
      '[Ngrok] reconnect failed',
      '[Ngrok] connected',
      'Something FAILED here',
      'an Error in the middle',
      '   ',
      'all good',
    ];
    process.stdout.write(out.join('\r\n') + '\n', () => process.stdout.write('[CTL] {"type":"server:ready"}\n'));
    ${quits}`;
  const seen = {};
  for (const kind of Object.keys(MANAGERS)) {
    const { manager, logs, states } = await fixture(t, kind, program);
    assert.equal((await manager.start()).success, true);
    await until(() => states.some((s) => s.state === 'running'), `${kind} ready`);
    await until(() => logs.some((l) => l.message === 'all good'), `${kind} last line`);
    await manager.stop();
    seen[kind] = logs.map(({ type, category, message, raw }) => ({ type, category: category ?? null, message, raw: raw ?? null }));
  }
  assert.ok(seen.electron.length >= 12);
  assert.deepEqual(seen.shell, seen.electron);
});
