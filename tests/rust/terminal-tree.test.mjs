// SPEC-011 R4a: what terminal_execute does with the processes a command starts (AC9-AC11). Each command
// writes the number of a process it started into a file outside the root of its server; the test then asks
// Windows whether that process is still there and, in `finally`, ends only the processes it learnt this way.
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs/promises';
import path from 'node:path';
import { ask } from './_pair.mjs';
import { scene, deep, delay } from './_write.mjs';
import { HOST, needTerminal } from './_terminal.mjs';

// A cold PowerShell on a hosted runner takes seconds to start, and the child is a second one: 3 s ended the tree before it wrote its number.
// Each side is warmed up with one plain command first, and the limit leaves room for the two cold starts that remain (the child and the first command of a tree).
// On a hosted runner the first command of the TS oracle sometimes took more than 20 s to start, so the limit is 45 s.
const LIMIT = 45000;
const alive = pid => { try { process.kill(pid, 0); return true; } catch (error) { return error.code === 'EPERM'; } };
async function number(file, ms = LIMIT) {
  for (const until = Date.now() + ms; Date.now() < until; await delay(50)) {
    const text = await fs.readFile(file, 'utf8').catch(() => '');
    if (/^\d+\s*$/.test(text)) return Number(text);
  }
  throw new Error(`no process number in ${path.basename(file)}`);
}
// When no number comes, what the call answered says why (on a runner the log of a run needs a sign-in).
async function numberOf(file, call, side, client) {
  try {
    return await number(file);
  } catch (error) {
    const got = await Promise.race([call, delay(70000).then(() => 'no answer within 70 s')]);
    const log = await fs.readFile(`${file}.log`, 'utf8').catch(() => 'no log');
    const probes = client ? await probe(client, file) : '';
    throw new Error(`${side}: ${error.message}; the child: ${log.trim()}; the call answered: ${JSON.stringify(got).slice(0, 300)}; probes: ${probes}`);
  }
}
// What the server does with a plain command, a write beside `file` and a Start-Process, and in how many ms.
async function probe(client, file) {
  const tries = { plain: 'Write-Output ok', write: `'x' | Set-Content -LiteralPath '${file}.probe'; Get-Content -LiteralPath '${file}.probe'`, start: "(Start-Process powershell -PassThru -WindowStyle Hidden -ArgumentList '-NoProfile','-Command','exit 0').Id" };
  const out = [];
  for (const [name, command] of Object.entries(tries)) {
    const at = Date.now();
    const got = await ask(client, 'terminal_execute', { command, timeout_ms: 30000 }).then(entry => { const a = answer(entry); return `${a.exitCode}/${a.timedOut ? 'timeout' : 'in time'}/${JSON.stringify((a.stdout + a.stderr).trim().slice(0, 120))}`; }, error => `error ${error.message.slice(0, 120)}`);
    out.push(`${name} ${Date.now() - at} ms ${got}`);
  }
  return out.join(', ');
}
async function gone(pid, ms) {
  for (const until = Date.now() + ms; Date.now() < until; await delay(50)) if (!alive(pid)) return true;
  return !alive(pid);
}
// PowerShell that starts a hidden PowerShell writing its number to `file` and waiting a minute.
// What became of the child (it writes nothing to the answer, which both servers must give alike) goes to `<file>.log`.
const child = file => `"outer $PID" | Set-Content -LiteralPath '${file}.log'; $c = Start-Process powershell -PassThru -WindowStyle Hidden -ArgumentList '-NoProfile','-Command',"Set-Content -LiteralPath '${file}' -Value \`$PID; Start-Sleep 60"; "started $($c.Id)" | Add-Content -LiteralPath '${file}.log'; Start-Sleep 2; "exited $($c.HasExited), code $($c.ExitCode)" | Add-Content -LiteralPath '${file}.log'`;
const answer = entry => JSON.parse(entry.result.content[0].text);

async function each(sides, run) {
  await needTerminal(sides.rust.client);
  const found = [];
  try {
    for (const side of ['ts', 'rust']) {
      await ask(sides[side].client, 'terminal_execute', { command: 'Write-Output warm', timeout_ms: 60000 });
      await run(side, sides[side], pid => found.push(pid));
    }
  } finally {
    for (const pid of found) if (alive(pid)) { try { process.kill(pid); } catch { /* already gone */ } }
  }
}

test('R4a: at the time limit the whole tree of the command ends and the answer comes in time', { timeout: 240000 }, async t => {
  await scene(t, HOST, async (c, sides) => {
    const answers = {};
    await each(sides, async (side, s, learnt) => {
      const file = path.join(s.f.outside, 'child.txt');
      const started = Date.now();
      const call = ask(s.client, 'terminal_execute', { command: `${child(file)}; Start-Sleep 60`, timeout_ms: LIMIT });
      const pid = await numberOf(file, call, side, s.client); learnt(pid);
      const got = await call;
      const took = Date.now() - started;
      assert.ok(took < LIMIT + 2000 + 1500, `${side}: the answer came ${took} ms after the call`);
      assert.equal(await gone(pid, 2000), true, `${side}: the process the command started is still running`);
      answers[side] = deep(got, text => text.split(s.f.outside).join('<OUTSIDE>'));
    });
    assert.equal(answer(answers.ts).timedOut, true, 'the TS oracle did not report the time limit');
    assert.deepEqual(answers.rust, answers.ts, 'Rust answers a command over its time limit differently from TS');
  }, true);
});

test('R4a: at the time limit the Rust server also ends a process whose parent has already exited', { timeout: 240000 }, async t => {
  await scene(t, HOST, async (c, sides) => {
    const left = {};
    await each(sides, async (side, s, learnt) => {
      const file = path.join(s.f.outside, 'orphan.txt');
      // cmd starts the process in the background and exits at once: the process has no parent any more.
      const orphan = `cmd /d /c 'start "" /b powershell -NoProfile -Command "Set-Content -LiteralPath ''${file}'' -Value $PID; Start-Sleep 60"'; Start-Sleep 60`;
      const call = ask(s.client, 'terminal_execute', { command: orphan, timeout_ms: LIMIT });
      const pid = await numberOf(file, call, side, s.client); learnt(pid);
      await call;
      left[side] = !(await gone(pid, 2000));
    });
    t.diagnostic(`a process without a parent is left by TS: ${left.ts}`);
    assert.equal(left.rust, false, 'the Rust server left a process of the command running after the time limit');
  }, true);
});

test('R4a: a cancelled call ends the tree of its command', { timeout: 240000 }, async t => {
  await scene(t, HOST, async (c, sides) => {
    // AC10 since 15.12: what TS leaves is recorded; the Rust server must end the tree.
    const left = {};
    await each(sides, async (side, s, learnt) => {
      const file = path.join(s.f.outside, 'cancel.txt');
      const stop = new AbortController();
      const call = s.client.callTool({ name: 'terminal_execute', arguments: { command: `${child(file)}; Start-Sleep 60` } }, undefined, { signal: stop.signal })
        .then(() => 'answered', () => 'cancelled');
      const pid = await numberOf(file, call, side, s.client); learnt(pid);
      stop.abort();
      assert.equal(await call, 'cancelled');
      left[side] = !(await gone(pid, 2000 + 1500));
    });
    t.diagnostic(`the process of a cancelled command is left by TS: ${left.ts}`);
    assert.equal(left.rust, false, 'rust: the process of a cancelled command is still running');
    const marked = async side => (await c.trail(side)).filter(entry => entry.tool === 'terminal_execute').map(entry => entry.aborted ?? entry.details?.aborted);
    assert.deepEqual(await marked('rust'), await marked('ts'), 'the audit records of the cancelled call differ');
  }, true);
});

test('R4a: a background process outlives the command and the server, and the answer does not wait for it', { timeout: 240000 }, async t => {
  await scene(t, HOST, async (c, sides) => {
    const answers = {};
    await each(sides, async (side, s, learnt) => {
      const file = path.join(s.f.outside, 'background.txt');
      const started = Date.now();
      const got = await ask(s.client, 'terminal_execute', { shell: 'cmd',
        command: `start "" /b powershell -NoProfile -Command "Set-Content -LiteralPath '${file}' -Value $PID; Start-Sleep 30"` });
      const pid = await number(file); learnt(pid);
      assert.ok(Date.now() - started < 15000, `${side}: the answer waited for the background process`);
      assert.equal(alive(pid), true, `${side}: the background process did not outlive the command`);
      if (side === 'ts') await s.server.stop(); else { s.server.child.stdin.end(); await s.server.exit; }
      await delay(500);
      assert.equal(alive(pid), true, `${side}: stopping the server ended the background process`);
      answers[side] = deep(got, text => text.split(s.f.outside).join('<OUTSIDE>'));
    });
    assert.equal(answer(answers.ts).backgroundLeft, true, 'the TS oracle did not report the background process');
    assert.deepEqual(answers.rust, answers.ts, 'Rust answers a command with a background process differently from TS');
  }, true);
});
