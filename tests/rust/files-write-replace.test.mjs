// SPEC-011 R3b: file_replace against the TS oracle. The stand is in _write.mjs.
import test from 'node:test';
import assert from 'node:assert/strict';
import { once } from 'node:events';
import fs from 'node:fs/promises';
import path from 'node:path';
import { MARKER, stopNative, ask, kind } from './_pair.mjs';
import { BS, AUDIT, deep, scene, each, text } from './_write.mjs';

test('R3b file_replace: the same answers and the same trees', { timeout: 180000 }, async t => {
  await scene(t, {}, async (c, { ts }) => {
    const first = await c.both('one place', 'file_replace', { path: 'notes.md', target: 'one', replacement: 'ONE' }, 'ok');
    const again = await c.both('the same call again', 'file_replace', { path: 'notes.md', target: 'one', replacement: 'ONE' }, 'ok');
    await each(c, [
      ['two places', 'file_replace', { path: 'notes.md', target: 'two', replacement: 'TWO' }, 'err'],
      ['every place', 'file_replace', { path: 'notes.md', target: 'two', replacement: 'TWO', allow_multiple: true }, 'ok'],
      ['every place, again', 'file_replace', { path: 'notes.md', target: 'two', replacement: 'TWO', allow_multiple: true }, 'err'],
      ['no place', 'file_replace', { path: 'notes.md', target: 'absent', replacement: 'x' }, 'err'],
      ['no place, and the new text is there twice', 'file_replace', { path: 'notes.md', target: 'absent', replacement: 'TWO' }, 'err'],
      ['no place, and the new text is empty', 'file_replace', { path: 'notes.md', target: 'absent', replacement: '' }, 'err'],
      ['to nothing', 'file_replace', { path: 'notes.md', target: 'three\n', replacement: '' }, 'ok'],
      ['text that looks like a pattern', 'file_replace', { path: 'notes.md', target: 'ONE', replacement: "$& $$ $' $1" }, 'ok'],
      ['line ends', 'file_replace', { path: 'crlf.txt', target: 'a\r\nb', replacement: 'a\nb' }, 'ok'],
      ['after a mark', 'file_replace', { path: 'bom.txt', target: 'bom', replacement: 'BOM' }, 'ok'],
      ['cyrillic', 'file_replace', { path: 'данные/файл.txt', target: 'дан', replacement: 'ДАН' }, 'ok'],
      ['through a link that stays inside', 'file_replace', { path: 'link-in/04.txt', target: 'four', replacement: '4' }, 'ok'],
      ['an extra argument', 'file_replace', { path: 'sub/deep/05.txt', target: 'five', replacement: '5', extra: true }, 'ok'],
      // A swap gives the name another file: the name outside keeps what it had (AC13).
      ['a file with two names', 'file_replace', { path: 'twin.txt', target: 'two', replacement: 'one of two' }, 'ok'],
      ['not UTF-8', 'file_replace', { path: 'cp1251.txt', target: 'a', replacement: 'b' }, 'err'],
      ['no file', 'file_replace', { path: 'nope.txt', target: 'a', replacement: 'b' }, 'err'],
      ['a folder', 'file_replace', { path: 'sub', target: 'a', replacement: 'b' }, 'err'],
      ['a link to a folder', 'file_replace', { path: 'link-in', target: 'a', replacement: 'b' }, 'err'],
      ['a file under a file', 'file_replace', { path: 'ordinary.txt/x', target: 'a', replacement: 'b' }, 'err'],
      ['a read-only file', 'file_replace', { path: 'ro.txt', target: 'read', replacement: 'READ' }, 'err'],
      ['up', 'file_replace', { path: '../x.txt', target: 'a', replacement: 'b' }, 'err'],
      ['outside', 'file_replace', f => ({ path: path.join(f.outside, 'sentinel.txt'), target: 'OUTSIDE', replacement: 'x' }), 'err'],
      ['through a link that leaves', 'file_replace', { path: 'link-out/sentinel.txt', target: 'OUTSIDE', replacement: 'x' }, 'err'],
      ['.env', 'file_replace', { path: '.env', target: 'private', replacement: 'public' }, 'err'],
      ['a protected file', 'file_replace', { path: 'owner-data/locked.txt', target: 'private', replacement: 'public' }, 'err'],
      ['in a protected folder', 'file_replace', { path: 'vault/secret.txt', target: 'private', replacement: 'public' }, 'err'],
      ['the audit file', 'file_replace', { path: AUDIT, target: 'a', replacement: 'b' }, 'err'],
      ['no arguments', 'file_replace', undefined, 'err'],
      ['no target', 'file_replace', { path: 'notes.md', replacement: 'x' }, 'err'],
      ['an empty target', 'file_replace', { path: 'notes.md', target: '', replacement: 'x' }, 'err'],
      ['no replacement', 'file_replace', { path: 'notes.md', target: 'TWO' }, 'err'],
      ['a flag that is not one', 'file_replace', { path: 'notes.md', target: 'TWO', replacement: 'x', allow_multiple: 'yes' }, 'err'],
      ['an empty path', 'file_replace', { path: '', target: 'a', replacement: 'b' }, 'err'],
    ]);
    const answer = reply => JSON.parse(reply.result.content[0].text);
    assert.deepEqual(answer(first), { path: '<ROOT>' + BS + 'notes.md', replacements: 1 });
    assert.deepEqual(answer(again), { path: '<ROOT>' + BS + 'notes.md', replacements: 0, already_applied: true });
    assert.equal(await text(ts.f, 'notes.md'), "$& $$ $' $1\nTWO\nTWO\n");
    assert.equal(await text(ts.f, 'crlf.txt'), 'a\nb\r\n');
    assert.equal(await text(ts.f, 'bom.txt'), '\ufeffBOM');
    assert.deepEqual(await fs.readFile(ts.f.at('cp1251.txt')), Buffer.from([0xcf, 0xf0, 0xe8, 0xe2, 0xe5, 0xf2]));
    assert.equal(await text(ts.f, 'twin.txt'), 'one of two names');
    assert.equal(await fs.readFile(path.join(ts.f.outside, 'twin.txt'), 'utf8'), 'two names');
    assert.equal(await fs.readFile(path.join(ts.f.outside, 'sentinel.txt'), 'utf8'), 'OUTSIDE_ONLY');
  });
});


test('R3b: twenty edits of one file at once all land, on both servers', { timeout: 120000 }, async t => {
  await scene(t, {}, async (c, sides) => {
    const edits = Array.from({ length: 20 }, (_, i) => ({ path: 'queue.txt', target: `item-${i} old`, replacement: `item-${i} new` }));
    const done = {};
    for (const side of ['ts', 'rust']) {
      const replies = await Promise.all(edits.map(args => ask(sides[side].client, 'file_replace', args)));
      done[side] = replies.map(reply => deep(reply, c.plain[side]));
    }
    const expected = Array.from({ length: 20 }, (_, i) => `item-${i} new\n`).join('');
    assert.deepEqual(done.ts.map(kind), edits.map(() => 'ok'), 'the TS oracle lost an edit');
    assert.equal(await text(sides.ts.f, 'queue.txt'), expected);
    const absent = done.rust.some(reply => reply.thrown?.includes('Unknown or disabled tool'));
    assert.equal(absent, false, 'the Rust binary has no handler for file_replace: R3b is not implemented in it');
    assert.deepEqual(done.rust, done.ts);
    assert.equal(await text(sides.rust.f, 'queue.txt'), expected);
    // Every edit again: each one is found already made.
    for (const args of edits) await c.both(`again ${args.target}`, 'file_replace', args, 'ok');
  });
});
