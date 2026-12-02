// Shared by the tests that compare the Rust server with the TS reference: both are children of the test
// on one prepared tree with the same owner settings, and every call is sent to both in the same order.
import assert from 'node:assert/strict';
import fs from 'node:fs/promises';
import { isDeepStrictEqual } from 'node:util';
import { start, within } from './_native.mjs';
import { startServer } from '../conformance/_server.mjs';

export const MARKER = 'fixture-marker-"q"-0123456789'; // Stands in for a configured credential; never a real one.

export async function stopNative(s) {
  if (!s) return;
  s.child.stdin.end();
  await within(s.exit, 5000, 'The Rust child did not stop').catch(() => s.child.kill());
}
/** Both servers on the tree `f` ({ root, at }). `extra` are owner settings given to both. */
export async function servers(t, f, extra = {}) {
  const shared = { BASIC_AUTH_PASSWORD: MARKER, ...extra };
  const ts = await startServer({ root: f.root, env: { ...shared, AUDIT_LOG_FILE: f.at('audit-ts.jsonl') } });
  try {
    const rs = await start(t, { root: f.root,
      env: { ...shared, AUDIT_LOG_FILE: f.at('audit-rust.jsonl'), DOTENV_PATH: f.at('.fixture-settings', '.env') } });
    return { ts, rs };
  } catch (error) { await ts.stop(); throw error; }
}
// Everything an SDK client sees of one call: the whole result, or the protocol error.
export async function ask(client, name, args) {
  try { return { result: await client.callTool({ name, arguments: args }) }; }
  catch (error) { return { thrown: String(error?.message ?? error) }; }
}
export const kind = answer => answer.thrown !== undefined ? 'throw' : answer.result.isError ? 'err' : 'ok';
export const body = answer => JSON.parse(answer.result.content[0].text);
/**
 * `lane(ts, rust, tag)` gives a function that sends one call to a TS client and then to a Rust client and
 * returns the TS answer. `expect` is how the TS oracle must answer: two identical failures prove nothing.
 */
export function comparer() {
  const log = [], diffs = [], oracle = [];
  const lane = (ts, rust, tag = '') => async (id, name, args, expect) => {
    const want = await ask(ts, name, args), got = await ask(rust, name, args);
    log.push({ id: tag + id, name, args, expect, ts: want, rust: got });
    if (kind(want) !== expect) oracle.push(tag + id);
    if (!isDeepStrictEqual(got, want)) diffs.push(tag + id);
    return want;
  };
  async function finish() {
    if (process.env.R3A_DUMP && log.length) await fs.appendFile(process.env.R3A_DUMP, log.map(e => JSON.stringify(e)).join('\n') + '\n');
    assert.deepEqual(oracle, [], 'the TS oracle did not answer these calls as the test expects');
    assert.deepEqual(diffs, [], `Rust differs from TS in ${diffs.length} of ${log.length} calls`);
  }
  return { lane, finish, log };
}
// The refusals a server recorded for its owner, without the time they happened.
export async function refusals(file) {
  const lines = (await fs.readFile(file, 'utf8')).split('\n').filter(Boolean);
  return lines.map(line => { const { timestamp, ...rest } = JSON.parse(line); return rest; });
}
