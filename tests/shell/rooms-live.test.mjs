// The chain the rooms panel uses, with no window: the manager forwards the frame to a real server and the answer
// comes back as an event. A live run once ended with "the server did not take the command" because the switch
// left the server unable to start and the manager dropped the number of roles.
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import readline from 'node:readline';
import { spawn } from 'node:child_process';

const harness = path.resolve(process.env.SHELL_HARNESS_BIN || 'shell/target/debug/manager-harness.exe');
const server = path.resolve(process.env.RUST_SERVER_BIN || 'target/debug/mcp-terminal-server.exe');
const skip = fs.existsSync(harness) && fs.existsSync(server) ? false : 'the harness or the Rust server is not built';

test('the panel opens a room through the manager: the phrases come back and carry no goal', { skip }, async (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'rooms-live-'));
  // The folder goes away in the one cleanup below, after the harness has stopped the server.
  const port = 3300 + Math.floor(Math.random() * 400);
  fs.mkdirSync(path.join(dir, 'workspace'));
  fs.mkdirSync(path.join(dir, 'local'));
  fs.writeFileSync(
    path.join(dir, '.env'),
    [
      `PORT=${port}`, 'HOST=127.0.0.1', `MCP_API_KEY=${'a'.repeat(64)}`, 'AUTH_METHODS=bearer',
      `ALLOWED_HOSTS=localhost:${port};127.0.0.1:${port}`, `FILES_ROOT=${path.join(dir, 'workspace')}`,
      'FULL_ACCESS=false', 'SWARM=on', 'ACCESS_TOKENS=on', '',
    ].join('\n'),
  );
  const child = spawn(harness, ['--program', server, '--config', dir, '--port', String(port)], {
    stdio: ['pipe', 'pipe', 'inherit'],
    env: { ...process.env, LOCALAPPDATA: path.join(dir, 'local') },
  });
  const lines = [];
  const waiting = [];
  readline.createInterface({ input: child.stdout }).on('line', (line) => {
    let message;
    try { message = JSON.parse(line); } catch { return; }
    lines.push(message);
    for (const one of [...waiting]) {
      if (one.test(message)) { waiting.splice(waiting.indexOf(one), 1); one.resolve(message); }
    }
  });
  const wait = (test, ms = 25000) => {
    const seen = lines.find(test);
    if (seen) return Promise.resolve(seen);
    return new Promise((resolve, reject) => {
      waiting.push({ test, resolve });
      setTimeout(() => reject(new Error(`no line in ${ms} ms; last: ${JSON.stringify(lines.slice(-3))}`)), ms).unref();
    });
  };
  const send = (message) => child.stdin.write(`${JSON.stringify(message)}\n`);
  const gone = new Promise((resolve) => child.once('exit', resolve));
  t.after(async () => {
    child.stdin.end();
    await Promise.race([gone, new Promise((resolve) => setTimeout(resolve, 8000).unref())]);
    child.kill();
    try {
      fs.rmSync(dir, { recursive: true, force: true, maxRetries: 8, retryDelay: 400 });
    } catch {
      // a temporary folder left behind is harmless
    }
  });

  send({ id: 1, cmd: 'start' });
  await wait((m) => m.event === 'status' && m.status && m.status.state === 'running');

  const goal = 'Check the chain of the panel';
  send({ id: 2, cmd: 'history', frame: { type: 'room:open', request_id: 'rooms-live-1', goal, roles: 2, lang: 'en' } });
  assert.equal((await wait((m) => m.id === 2)).value, true, 'the manager hands the command to the server');
  const frame = (await wait((m) => m.event === 'history' && m.frame && m.frame.request_id === 'rooms-live-1')).frame;
  assert.equal(frame.ok, true, JSON.stringify(frame));
  assert.match(frame.phrase, /room_join/);
  assert.equal(frame.roles.length, 2, 'the number of roles reaches the server');
  for (const role of frame.roles) assert.match(role.phrase, /room_join/);
  assert.ok(![frame.phrase, ...frame.roles.map((r) => r.phrase)].some((p) => p.includes(goal)), 'a phrase does not carry the goal');

  const roomNumber = frame.room;
  const ask = async (id, extra) => {
    send({ id, cmd: 'history', frame: { request_id: `rooms-live-${id}`, room: roomNumber, ...extra } });
    assert.equal((await wait((m) => m.id === id)).value, true, `the manager hands ${extra.type} to the server`);
    return (await wait((m) => m.event === 'history' && m.frame && m.frame.request_id === `rooms-live-${id}`)).frame;
  };
  const saved = await ask(4, { type: 'room:role', name: 'QA', prompt: 'Check as QA prompt-7c1d' });
  assert.equal(saved.ok, true, JSON.stringify(saved));
  const listed = await ask(5, { type: 'room:roles' });
  assert.equal(listed.roles.length, 5, 'four of the server and one of the owner');
  assert.ok(JSON.stringify(listed).includes('prompt-7c1d'), 'the text of the prompt reaches the server');
  const seat = await ask(6, { type: 'room:seat', to: 'nobody', role: 'tester' });
  assert.equal(seat.ok, false, 'a seat that does not exist is refused by the server, not by the manager');
  const step = await ask(7, { type: 'room:step', id: 1, text: 'Edit', to: '' });
  assert.equal(step.error, 'NOT_FOUND', 'the number of the step reaches the server: ' + JSON.stringify(step));

  send({ id: 3, cmd: 'history', frame: { type: 'server:stop' } });
  assert.equal((await wait((m) => m.id === 3)).value, false, 'a command that is not known does not reach the server');
});
