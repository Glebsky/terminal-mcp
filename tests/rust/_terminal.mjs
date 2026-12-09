// Shared by terminal.test.mjs and terminal-tree.test.mjs (SPEC-011 R4a).
import assert from 'node:assert/strict';

// Both servers start commands with the same system variables, so a command sees the same machine in each.
// The TS fixture passes these itself; the Rust fixture passes only a few, so they are given to both.
export const HOST = Object.fromEntries(Object.entries(process.env).filter(([name, value]) => value !== undefined &&
  /^(path|pathext|systemroot|windir|comspec|temp|tmp|tmpdir|home|userprofile|appdata|localappdata|programfiles(?:\(x86\))?|programw6432|os|processor_architecture|lang|lc_all)$/i.test(name)));
export const ps = (command, extra = {}) => ({ command, ...extra });
export const cmd = (command, extra = {}) => ({ command, shell: 'cmd', ...extra });

// The named reason of a failure before R4a is implemented (AC1): the binary does not offer the tool.
export async function needTerminal(client) {
  const offered = (await client.listTools()).tools.map(tool => tool.name);
  assert.ok(offered.includes('terminal_execute'), `the Rust binary has no terminal_execute (${offered.length} tools): R4a is not implemented in it`);
}
