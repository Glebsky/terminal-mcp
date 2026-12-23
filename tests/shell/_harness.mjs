// Drives the shell's Rust server manager (shell/manager) through its test harness: the calls the window makes
// (start, stop, restart, getConfig, saveConfig) with their answers, and the events it receives.
// Commands go to the harness as JSON lines on stdin; replies and events come back on stdout in order.
import { spawn } from 'node:child_process';
import { createInterface } from 'node:readline';
import fs from 'node:fs';
import path from 'node:path';

export function harnessBin() {
  const bin = process.env.SHELL_HARNESS_BIN || path.resolve('shell/target/debug/manager-harness.exe');
  if (!fs.existsSync(bin)) throw new Error(`manager-harness not found at ${bin}: the shell workspace is not built (cargo build --manifest-path shell/Cargo.toml)`);
  return bin;
}

/** A manager with the methods the tests use, backed by the Rust manager in a harness process. */
export async function rustManager(projectRoot, configDir) {
  const child = spawn(harnessBin(), ['--project', projectRoot, '--config', configDir, '--node', process.execPath], {
    stdio: ['pipe', 'pipe', 'inherit'],
    windowsHide: true,
  });
  const exited = new Promise((resolve) => child.once('exit', resolve));
  const waiting = new Map();
  let seq = 0;
  let status = null;
  let onLog = null;
  let onStatus = null;
  let onMonitor = null;
  createInterface({ input: child.stdout, crlfDelay: Infinity }).on('line', (line) => {
    const message = JSON.parse(line);
    if (message.event === 'status') { status = message.status; onStatus?.(message.status); }
    else if (message.event === 'log') onLog?.(message.entry);
    else if (message.event === 'snapshot') onMonitor?.(message.snapshot);
    else if (waiting.has(message.id)) { const done = waiting.get(message.id); waiting.delete(message.id); done(message); }
  });
  child.once('exit', (code) => { for (const done of waiting.values()) done({ ok: false, error: `harness exited with ${code}` }); waiting.clear(); });
  const call = (cmd, extra = {}) => new Promise((resolve) => {
    const id = ++seq;
    waiting.set(id, resolve);
    child.stdin.write(JSON.stringify({ id, cmd, ...extra }) + '\n');
  });
  const value = async (cmd, extra) => {
    const reply = await call(cmd, extra);
    if (!reply.ok) throw new Error(reply.error);
    return reply.value;
  };
  status = await value('status');
  return {
    pid: child.pid,
    setCallbacks(log, changed) { onLog = log; onStatus = changed; },
    setMonitorCallback(callback) { onMonitor = callback; },
    setMonitoring(enabled) { void call('setMonitoring', { enabled }); },
    getStatus() { return { ...status }; },
    start: () => value('start'),
    stop: () => value('stop'),
    restart: () => value('restart'),
    getEnvConfig: () => value('getConfig'),
    saveEnvConfig: (config) => value('saveConfig', { config }),
    getEnvPath: () => value('envPath'),
    async close() {
      if (child.exitCode === null) child.stdin.end();
      await exited;
    },
  };
}
