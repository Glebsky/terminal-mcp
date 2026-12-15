// SPEC-011 R3b: the tools that change files in sessions, at once, switched off, watched and at shutdown. The stand is in _write.mjs.
import test from 'node:test';
import assert from 'node:assert/strict';
import { once } from 'node:events';
import fs from 'node:fs/promises';
import path from 'node:path';
import { start, reserve, release, within } from './_native.mjs';
import { MARKER, stopNative, ask, kind } from './_pair.mjs';
import { snapshotTree, diffTrees } from './_tree.mjs';
import { connect, toolContract } from '../conformance/_client.mjs';
import { TOOLS, BS, plant, shot, marker, deep, said, clearPort, scene, text, delay, parsed, hold } from './_write.mjs';

test('R3b: an SSE session changes files from its own working folder, and a tree that goes takes the working folders in it to the root', { timeout: 120000 }, async t => {
  const open = [];
  try {
    await scene(t, {}, async (c, sides) => {
      const session = async () => {
        const lane = {};
        for (const side of ['ts', 'rust']) open.push(lane[side] = await connect(sides[side].server, 'sse'));
        return lane;
      };
      const cwd = async (id, via) => parsed(await c.both(id, 'workspace_get_cwd', {}, 'ok', via)).cwd;
      const root = '<ROOT>';
      await c.both('the shared folder', 'workspace_set_cwd', { path: 'sub' }, 'ok');
      const one = await session(); // A session starts from the shared folder of that moment.
      await c.both('the folder of a session', 'workspace_set_cwd', { path: 'deep' }, 'ok', one);
      await c.both('a session writes', 'file_write', { path: 's.txt', data: 'session' }, 'ok', one);
      await c.both('a request writes', 'file_write', { path: 's.txt', data: 'shared' }, 'ok');
      await c.both('a session moves', 'file_move', { source: '05.txt', destination: 'made/five.txt' }, 'ok', one);
      await c.both('a session replaces', 'file_replace', { path: 'made/five.txt', target: 'five', replacement: '5' }, 'ok', one);
      assert.equal(await text(sides.ts.f, 'sub', 'deep', 's.txt'), 'session');
      assert.equal(await text(sides.ts.f, 'sub', 's.txt'), 'shared');
      assert.equal(await text(sides.ts.f, 'sub', 'deep', 'made', 'five.txt'), '5');
      const two = await session();
      await c.both('the folder of another session', 'workspace_set_cwd', f => ({ path: f.at('dir-full') }), 'ok', two);
      assert.equal(await cwd('another session is there', two), root + BS + 'dir-full');
      // A session removes the tree it works in: its folder and the shared one are the root again.
      await c.both('a session removes the tree', 'file_delete', f => ({ path: f.at('sub'), recursive: true }), 'ok', one);
      assert.equal(await cwd('the session after it', one), root);
      assert.equal(await cwd('a request after it', undefined), root);
      assert.equal(await cwd('another session after it', two), root + BS + 'dir-full');
      await c.both('a session writes from the root', 'file_write', { path: 'from-root.txt', data: 'r' }, 'ok', one);
      assert.equal(await text(sides.ts.f, 'from-root.txt'), 'r');
      // A request removes the tree another session works in: that session keeps its folder, as in TS.
      await c.both('a request removes the tree of a session', 'file_delete', f => ({ path: f.at('dir-full'), recursive: true }), 'ok');
      assert.equal(await cwd('that session after it', two), root + BS + 'dir-full');
      await c.both('that session writes', 'file_write', { path: 'again.txt', data: 'a' }, 'ok', two);
      assert.equal(await text(sides.ts.f, 'dir-full', 'again.txt'), 'a');
      // A configured credential in an answer is replaced whole (AC9).
      const secret = await c.both('a path that holds a configured secret', 'file_replace', { path: `x ${MARKER}.txt`, target: 'a', replacement: 'b' }, 'err');
      const told = secret.result.content[0].text;
      assert.ok(told.includes('[REDACTED]') && !told.includes('fixture-marker'), 'the oracle answered with a configured secret: ' + told);
    });
  } finally { await Promise.allSettled(open.map(client => client.close())); }
});


test('R3b: a tool that changes files and was switched off by the owner is neither listed nor callable', { timeout: 30000 }, async t => {
  const f = await plant();
  let s, client;
  try {
    s = await start(t, { root: f.root, port: await clearPort(), env: { DISABLED_TOOLS: 'file_write, FILE_DELETE;file_move_extra' } });
    client = await connect(s);
    const off = ['file_write', 'file_delete'];
    assert.deepEqual((await client.listTools()).tools.map(tool => tool.name).filter(name => TOOLS.includes(name)), TOOLS.filter(name => !off.includes(name)));
    const before = await shot(f);
    for (const [name, args] of [['file_write', { path: 'a.txt', data: 'x' }], ['file_delete', { path: 'a.txt' }]]) {
      const reply = await ask(client, name, args);
      assert.ok(reply.thrown?.includes('Unknown or disabled tool'), `${name} is switched off, and answers: ${said(reply)}`);
    }
    assert.deepEqual(diffTrees(before, await shot(f)), [], 'a tool that is switched off changed the tree');
    assert.equal(kind(await ask(client, 'file_move', { source: 'a.txt', destination: 'b.txt' })), 'ok');
    assert.equal(kind(await ask(client, 'file_mkdir', { path: 'still/works' })), 'ok');
  } finally { await client?.close().catch(() => {}); await stopNative(s); await f.cleanup(); }
});


test('R3b: the monitor names a tool that changes files and carries no path, content or key', { timeout: 30000 }, async t => {
  const f = await plant();
  let s, client;
  try {
    s = await start(t, { root: f.root, port: await clearPort(), env: { BASIC_AUTH_PASSWORD: MARKER } });
    const frames = () => s.events().filter(e => e.type === 'monitor:snapshot').map(e => e.snapshot);
    s.child.stdin.write(JSON.stringify({ type: 'monitor:set', enabled: true }) + '\n');
    client = await connect(s);
    const calls = [
      ['file_mkdir', { path: 'seen-dir' }, 'ok'],
      ['file_write', { path: 'seen-dir/seen-file.txt', data: 'monitored words' }, 'ok'],
      ['file_replace', { path: 'seen-dir/seen-file.txt', target: 'monitored', replacement: 'watched' }, 'ok'],
      ['file_move', { source: 'seen-dir/seen-file.txt', destination: 'seen-dir/seen-moved.txt' }, 'ok'],
      ['file_delete', { path: 'seen-dir', recursive: true }, 'ok'],
      ['file_write', { path: '.env', data: 'x' }, 'err'],
    ];
    for (const [name, args, expect] of calls) assert.equal(kind(await ask(client, name, args)), expect, name);
    const names = [...new Set(calls.map(([name]) => name))];
    const counted = () => new Set(frames().flatMap(x => x.operations).map(o => o.operation));
    for (const until = Date.now() + 6000; !names.every(n => counted().has(n));) {
      assert.ok(Date.now() < until, `the monitor did not report ${names}: it saw ${[...counted()]}`);
      await delay(50);
    }
    assert.equal(frames().at(-1).lastActivity.operation, 'file_write');
    const wire = JSON.stringify(frames());
    for (const detail of [s.key, path.basename(f.root), 'seen-', 'monitored', 'watched', '.env', 'fixture-marker']) {
      assert.equal(wire.includes(detail), false, `a monitor snapshot carries request or file details: ${detail}`);
    }
  } finally { await client?.close().catch(() => {}); await stopNative(s); await f.cleanup(); }
});


test('R3b: a move and a write that cross at once both end, in one of the two orders', { timeout: 120000 }, async t => {
  await scene(t, {}, async (c, sides) => {
    const N = 12;
    for (const side of ['ts', 'rust']) {
      const { f, client } = sides[side], calls = [];
      for (let i = 0; i < N; i++) {
        await fs.writeFile(f.at(`cross-p${i}.txt`), 'P');
        await fs.writeFile(f.at(`cross-s${i}.txt`), 'S');
        // One name is where a write lands and where a move lands.
        calls.push(['file_write', { path: `cross-q${i}.txt`, data: 'W' }]);
        calls.push(['file_move', { source: `cross-p${i}.txt`, destination: `cross-q${i}.txt`, overwrite: true }]);
        // One name is what a move takes away and where a write lands.
        calls.push(['file_move', { source: `cross-s${i}.txt`, destination: `cross-t${i}.txt` }]);
        calls.push(['file_write', { path: `cross-s${i}.txt`, data: 'N' }]);
      }
      const sent = Promise.all(calls.map(([name, args]) => ask(client, name, args)));
      const replies = await within(sent, 60000, `${side}: the crossing calls did not end`);
      const failed = replies.map((reply, i) => kind(reply) === 'ok' ? null : `${calls[i][0]} ${JSON.stringify(calls[i][1])}: ${said(reply)}`);
      assert.deepEqual(failed.filter(Boolean), [], `${side}: a crossing call failed: ${failed.filter(Boolean).join(' | ')}`);
      const read = name => fs.readFile(f.at(name), 'utf8').catch(() => null);
      for (let i = 0; i < N; i++) {
        const q = await read(`cross-q${i}.txt`), p = await read(`cross-p${i}.txt`);
        const replaced = parsed(replies[4 * i + 1]).replaced;
        // The write first: the move replaces what it wrote. The move first: the write replaces what it brought.
        assert.ok(p === null && ((q === 'P' && replaced === true) || (q === 'W' && replaced === false)),
          `${side}: pair ${i} onto one name ended as q=${q} p=${p} replaced=${replaced}`);
        const s = await read(`cross-s${i}.txt`), moved = await read(`cross-t${i}.txt`);
        assert.ok((moved === 'S' && s === 'N') || (moved === 'N' && s === null),
          `${side}: pair ${i} on one source ended as t=${moved} s=${s}`);
      }
      const left = (await fs.readdir(f.root)).filter(name => name.includes('.mcp-backup-') || name.endsWith('.tmp'));
      assert.deepEqual(left, [], `${side}: a backup or a temporary file was left behind`);
    }
  }, true);
});

test('R3b: a reader sees whole files only, and a file another program holds is written as TS writes it', { timeout: 180000 }, async t => {
  await scene(t, {}, async (c, sides) => {
    // Larger than one request used to be allowed in the Rust server (64 KB), smaller than MAX_FILE_BYTES.
    const versions = ['a', 'b'].map(letter => letter.repeat(300000));
    for (const side of ['ts', 'rust']) {
      const { f, client } = sides[side], file = f.at('whole.txt');
      await fs.writeFile(file, versions[0]);
      let stop = false, seen = 0;
      const torn = [];
      const reader = (async () => {
        while (!stop) {
          const got = await fs.readFile(file, 'utf8').catch(() => null);
          if (got === null) { await delay(1); continue; }
          seen++;
          if (!versions.includes(got)) torn.push(got.length);
          // A reader that never lets go of the file would keep every attempt to give it a new one away.
          await delay(3);
        }
      })();
      // The reader is stopped whatever happens: left running, it would keep the test from ending.
      try {
        for (let i = 1; i <= 30; i++) assert.equal(kind(await ask(client, 'file_write', { path: 'whole.txt', data: versions[i % 2] })), 'ok', side + ': write ' + i);
      } finally {
        stop = true;
        await reader;
      }
      assert.ok(seen > 0, `${side}: the reader read nothing`);
      assert.deepEqual(torn, [], `${side}: a reader saw a part of a file ${torn.length} times of ${seen}`);
    }
    // The retries of the reference take 1240 ms in all; then it writes into the file itself.
    const cases = [
      ['held through every attempt', 2600, 'file_write', { path: 'busy.txt', data: 'new words' }, 'ok', 'new words', true],
      ['let go between two attempts', 300, 'file_write', { path: 'busy.txt', data: 'new words' }, 'ok', 'new words', false],
      ['a replace in a held file', 2600, 'file_replace', { path: 'busy.txt', target: 'old', replacement: 'new' }, 'ok', 'new words', true],
      ['an append to a held file', 1200, 'file_write', { path: 'busy.txt', data: '!', append: true }, 'ok', 'old words!', false],
      ['a held file is not removed', 1500, 'file_delete', { path: 'busy.txt' }, 'err', 'old words', false],
      ['a held file is not moved', 1500, 'file_move', { source: 'busy.txt', destination: 'busy-moved.txt' }, 'err', 'old words', false],
    ];
    const outcome = { ts: [], rust: [] };
    for (const side of ['ts', 'rust']) {
      const { f, client } = sides[side];
      for (const [id, ms, name, args] of cases) {
        await fs.rm(f.at('busy-moved.txt'), { force: true });
        await fs.writeFile(f.at('busy.txt'), 'old words');
        const { gone } = await hold(f.at('busy.txt'), ms);
        const began = Date.now();
        const reply = deep(await ask(client, name, args), c.plain[side]);
        const slow = Date.now() - began >= 1200;
        const content = await fs.readFile(f.at('busy.txt'), 'utf8').catch(() => null);
        const moved = await fs.readFile(f.at('busy-moved.txt'), 'utf8').catch(() => null);
        await gone;
        outcome[side].push({ id, how: kind(reply), told: said(reply), content, moved, slow });
      }
      const left = (await fs.readdir(f.root)).filter(name => name.endsWith('.tmp'));
      assert.deepEqual(left, [], `${side}: a temporary file or a moved file was left behind`);
    }
    // Nothing is moved in any of the cases: a held file stays where it is.
    const expected = cases.map(([id, , , , how, content, slow]) => ({ id, how, content, moved: null, slow }));
    assert.deepEqual(outcome.ts.map(({ told, ...rest }) => rest), expected, 'the TS oracle did not treat a held file as the test expects');
    assert.deepEqual(outcome.rust, outcome.ts);
  }, true);
});

// The reference leaves after its grace bound whatever is still at work. The Rust server used to wait for
// a tool call to end, however long it took.
test('R3b: shutdown does not wait for a tool call that is still at work', { timeout: 120000 }, async t => {
  await scene(t, {}, async (c, sides) => {
    const { client, server, f } = sides.rust;
    // Hundreds of folders, one under another: seconds of work on any machine this runs on.
    let ended = false;
    const call = ask(client, 'file_mkdir', { path: 'slow' + '/b'.repeat(900) }).finally(() => { ended = true; });
    await delay(400);
    assert.ok(!ended, 'the call ended before the shutdown: it is too quick here to show anything');
    const began = Date.now();
    server.child.stdin.write('{"type":"shutdown"}\n');
    assert.equal(await within(server.exit, 6000, 'the server waited for the call instead of stopping'), 0);
    const took = Date.now() - began;
    assert.ok(took < 5000, `shutdown took ${took} ms`);
    await call;
    await fs.rm('\\\\?\\' + f.at('slow'), { recursive: true, force: true });
  }, true);
});
