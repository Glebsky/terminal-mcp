// SPEC-011 R4a: terminal_execute against the TS oracle (AC1-AC8, AC12, AC13). Each server works on its own
// tree from _write.mjs, every call goes to both, and the answers, the trees and the audit files must be equal.
// The commands are harmless: they print, fail, change folder, or look at variables. The process tree,
// time limits, cancelling and background processes are in terminal-tree.test.mjs.
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs/promises';
import path from 'node:path';
import { MARKER, ask } from './_pair.mjs';
import { toolContract } from '../conformance/_client.mjs';
import { TOOLS, contract, scene, each, parsed } from './_write.mjs';
import { HOST, ps, cmd, needTerminal } from './_terminal.mjs';

test('R4a: the catalog is twelve tools, terminal_execute described as the TS server describes it', { timeout: 60000 }, async t => {
  await scene(t, HOST, async (c, { ts, rust }) => {
    const names = [...TOOLS, 'terminal_execute'];
    const order = (await ts.client.listTools()).tools.map(tool => tool.name).filter(name => names.includes(name));
    assert.equal(order.length, 12, 'the TS server does not offer the twelve tools of R4a');
    const locked = contract.find(tool => tool.name === 'terminal_execute');
    const described = (await toolContract(ts.client)).filter(tool => names.includes(tool.name));
    assert.deepEqual(described.find(tool => tool.name === 'terminal_execute'), locked, 'the locked contract no longer matches the TS server');
    // Since R4b the Rust server also offers the browser tools; R4a checks its twelve among them.
    const offered = (await rust.client.listTools()).tools.map(tool => tool.name).filter(name => names.includes(name));
    assert.deepEqual(offered, order, `the Rust binary offers ${offered.length} tools, not the twelve of R4a`);
    assert.deepEqual((await toolContract(rust.client)).filter(tool => names.includes(tool.name)), described, 'the Rust server describes a tool differently from the TS server');
  });
});

// The TS fixture always clears DISABLED_TOOLS, so this is asked of the Rust server alone. The refusal is the
// one of a tool it does not have, the same words as the TS SDK gives for a tool that is not registered.
test('R4a: a tool the owner turned off is neither offered nor run', { timeout: 60000 }, async t => {
  await scene(t, { ...HOST, DISABLED_TOOLS: 'terminal_execute' }, async (c, { rust }) => {
    assert.equal((await rust.client.listTools()).tools.some(tool => tool.name === 'terminal_execute'), false, 'a turned off tool is offered');
    const got = await ask(rust.client, 'terminal_execute', ps('Write-Output x'));
    assert.match(got.thrown ?? '', /Unknown or disabled tool/, 'a turned off tool was run');
  }, true);
});

test('R4a: arguments, both shells, the error channel and exit codes give the same answers', { timeout: 180000 }, async t => {
  await scene(t, HOST, async c => {
    await each(c, [
      ['no arguments', 'terminal_execute', undefined, 'err'],
      ['an empty command', 'terminal_execute', ps(''), 'err'],
      ['a number for a command', 'terminal_execute', { command: 5 }, 'err'],
      ['another shell', 'terminal_execute', ps('echo x', { shell: 'bash' }), 'err'],
      ['a time limit of 0', 'terminal_execute', ps('echo x', { timeout_ms: 0 }), 'err'],
      ['a fractional time limit', 'terminal_execute', ps('echo x', { timeout_ms: 1.5 }), 'err'],
      ['a time limit over 900000', 'terminal_execute', ps('echo x', { timeout_ms: 900001 }), 'err'],
      ['a number for the folder', 'terminal_execute', ps('echo x', { cwd: 5 }), 'err'],
      ['an extra argument', 'terminal_execute', ps('Write-Output extra', { extra: true }), 'ok'],
      ['cyrillic and an emoji', 'terminal_execute', ps("Write-Output 'Привет, ёж 🙂'"), 'ok'],
      ['several lines', 'terminal_execute', ps("'one'; 'two'; ''; 'four'"), 'ok'],
      ['no output', 'terminal_execute', ps('$null'), 'ok'],
      ['the error channel', 'terminal_execute', ps("[Console]::Error.WriteLine('ошибка 🙂'); 'and out'"), 'ok'],
      ['exit 7', 'terminal_execute', ps('exit 7'), 'err'],
      ['a command that does not exist', 'terminal_execute', ps('no-such-command-r4a'), 'err'],
      ['a time limit given', 'terminal_execute', ps("'in time'", { timeout_ms: 60000 }), 'ok'],
      ['cmd: cyrillic and an emoji', 'terminal_execute', cmd('echo Привет, ёж 🙂'), 'ok'],
      ['cmd: the error channel', 'terminal_execute', cmd('1>&2 echo ошибка'), 'ok'],
      ['cmd: exit /b 7', 'terminal_execute', cmd('exit /b 7'), 'err'],
      ['cmd: a command that does not exist', 'terminal_execute', cmd('no-such-command-r4a'), 'err'],
    ]);
  });
});

test('R4a: cmd gets quotes, operators, percent signs and carets as written', { timeout: 120000 }, async t => {
  await scene(t, HOST, async c => {
    await each(c, [
      ['quotes', 'terminal_execute', cmd('echo "a b"'), 'ok'],
      ['and', 'terminal_execute', cmd('echo a & echo b'), 'ok'],
      ['a pipe', 'terminal_execute', cmd('echo x | findstr x'), 'ok'],
      ['a percent sign', 'terminal_execute', cmd('echo 100%'), 'ok'],
      ['an exclamation mark', 'terminal_execute', cmd('echo hi!'), 'ok'],
      ['a caret', 'terminal_execute', cmd('echo a^&b'), 'ok'],
      ['for', 'terminal_execute', cmd('for %f in (x y) do @echo %f'), 'ok'],
      ['the variable that carries the command', 'terminal_execute', cmd('set MCP_TERMINAL_COMMAND'), 'ok'],
      ['powershell: quotes inside', 'terminal_execute', ps(`Write-Output "say ""hi""" 'and ''so'''`), 'ok'],
    ]);
  });
});

test('R4a: the folder of a call and of the session, as in TS', { timeout: 180000 }, async t => {
  await scene(t, HOST, async c => {
    await each(c, [
      ['where it runs', 'terminal_execute', ps('(Get-Location).Path'), 'ok'],
      ['a relative folder', 'terminal_execute', ps('(Get-Location).Path', { cwd: 'sub' }), 'ok'],
      ['an absolute folder', 'terminal_execute', f => ps('(Get-Location).Path', { cwd: f.at('sub', 'deep') }), 'ok'],
      ['the folder is for that call only', 'workspace_get_cwd', {}, 'ok'],
      ['no such folder', 'terminal_execute', ps("Set-Content ran.txt 'x'", { cwd: 'nope' }), 'err'],
      ['a file for a folder', 'terminal_execute', ps("Set-Content ran.txt 'x'", { cwd: 'a.txt' }), 'err'],
      ['up from the root', 'terminal_execute', ps("Set-Content ran.txt 'x'", { cwd: '..' }), 'err'],
      ['outside', 'terminal_execute', f => ps("Set-Content ran.txt 'x'", { cwd: f.outside }), 'err'],
      ['through a link that leaves', 'terminal_execute', ps("Set-Content ran.txt 'x'", { cwd: 'link-out' }), 'err'],
      ['cd', 'terminal_execute', ps('cd sub'), 'ok'],
      ['after cd', 'workspace_get_cwd', {}, 'ok'],
      ['runs in the new folder', 'terminal_execute', ps('(Get-Location).Path'), 'ok'],
      ['Set-Location up', 'terminal_execute', ps('Set-Location ..'), 'ok'],
      ['after Set-Location', 'workspace_get_cwd', {}, 'ok'],
      // In cmd: PowerShell names the missing folder cut short, with the random name of each tree in it.
      ['cd that fails', 'terminal_execute', cmd('cd nope'), 'err'],
      ['after a failed cd', 'workspace_get_cwd', {}, 'ok'],
      ['cmd: cd', 'terminal_execute', cmd('cd sub'), 'ok'],
      ['after cmd cd', 'workspace_get_cwd', {}, 'ok'],
      ['cd with more after it', 'terminal_execute', ps("cd deep; 'moved'"), 'ok'],
      ['after cd with more', 'workspace_get_cwd', {}, 'ok'],
      ['cd out of the root', 'terminal_execute', f => ps(`cd '${f.outside}'`), 'ok'],
      ['after cd out of the root', 'workspace_get_cwd', {}, 'ok'],
    ]);
  });
});

test('R4a: a command does not see the secrets of the server, and what it prints of one is hidden', { timeout: 120000 }, async t => {
  const secrets = { MCP_API_KEY_EXTRA: 'unused', NGROK_AUTHTOKEN: 'fixture-ngrok-0123456789', TUNNEL_TOKEN: 'fixture-tunnel-0123456789',
    CLOUDFLARE_TUNNEL_TOKEN: 'fixture-cf-0123456789', TUNA_API_KEY: 'fixture-tuna-0123456789' };
  await scene(t, { ...HOST, ...secrets }, async c => {
    const seen = ['MCP_API_KEY', 'BASIC_AUTH_PASSWORD', 'DOTENV_PATH', 'NGROK_AUTHTOKEN', 'TUNNEL_TOKEN', 'CLOUDFLARE_TUNNEL_TOKEN', 'TUNA_API_KEY']
      .map(name => `'${name}=' + [bool]$env:${name}`).join('; ');
    await each(c, [
      ['which secrets a command sees', 'terminal_execute', ps(seen), 'ok'],
      ['the variables for encodings', 'terminal_execute', ps("$env:PYTHONIOENCODING; $env:LANG; $env:LC_ALL"), 'ok'],
      ['cmd: which secrets a command sees', 'terminal_execute', cmd('if defined MCP_API_KEY (echo key) else (echo no key)'), 'ok'],
      ['a secret printed', 'terminal_execute', ps(`Write-Output '${MARKER.replace(/'/g, "''")}'`), 'ok'],
      ['a secret in the error channel', 'terminal_execute', ps(`[Console]::Error.WriteLine('${MARKER.replace(/'/g, "''")}')`), 'ok'],
    ]);
    const printed = parsed(c.log.find(entry => entry.id === 'a secret printed').ts);
    assert.equal(printed.stdout.includes(MARKER), false, 'the TS oracle did not hide the secret');
  });
});

test('R4a: output over MAX_OUTPUT_BYTES is cut at a character', { timeout: 120000 }, async t => {
  await scene(t, { ...HOST, MAX_OUTPUT_BYTES: '5' }, async c => {
    await each(c, [
      ['cut inside an emoji', 'terminal_execute', ps("[Console]::Out.Write('Aé🙂Б')"), 'ok'],
      ['cut at a character', 'terminal_execute', ps("[Console]::Error.Write('AéБББ')"), 'ok'],
      ['both channels', 'terminal_execute', ps("[Console]::Out.Write('0123456789'); [Console]::Error.Write('жжжж')"), 'ok'],
      ['under the limit', 'terminal_execute', ps("[Console]::Out.Write('abc')"), 'ok'],
    ]);
    for (const id of ['cut inside an emoji', 'cut at a character', 'both channels']) {
      const answer = parsed(c.log.find(entry => entry.id === id).ts);
      assert.equal(answer.truncated, true, `${id}: the TS oracle did not cut`);
      for (const channel of [answer.stdout, answer.stderr]) {
        assert.ok(Buffer.byteLength(channel) <= 5 && !channel.includes('\ufffd'), `${id}: the TS oracle cut badly`);
      }
    }
  });
});

test('R4a: a program named like a shell in the working folder is not run by the Rust server', { timeout: 120000 }, async t => {
  await scene(t, HOST, async (c, { rust }) => {
    await needTerminal(rust.client);
    // A harmless stand-in: the system's whoami copied under the names of the shells, writing nothing itself.
    // If one were run instead of the real shell, the answer would be whoami's output and not the command's.
    for (const name of ['powershell.exe', 'cmd.exe']) {
      await fs.copyFile(path.join(process.env.SystemRoot, 'System32', 'whoami.exe'), rust.f.at(name));
    }
    const call = async args => JSON.parse((await rust.client.callTool({ name: 'terminal_execute', arguments: args })).content[0].text);
    const viaPs = await call(ps("Write-Output 'real powershell'"));
    const viaCmd = await call(cmd('echo real cmd'));
    assert.equal(viaPs.stdout.trim(), 'real powershell', 'the Rust server ran a program from the working folder for PowerShell');
    assert.equal(viaCmd.stdout.trim(), 'real cmd', 'the Rust server ran a program from the working folder for cmd');
    // TS takes the shells by their short names until O8 is decided; its answer here is not an expectation.
  }, true);
});
