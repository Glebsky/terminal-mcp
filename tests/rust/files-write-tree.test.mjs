// SPEC-011 R3b: file_move and file_delete, the tools that take a whole tree, against the TS oracle. The stand is in _write.mjs.
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs/promises';
import path from 'node:path';
import { start, reserve, release, within } from './_native.mjs';
import { MARKER, stopNative, ask, kind } from './_pair.mjs';
import { PRIVATE, AUDIT, shot, deep, scene, each, text, beyond } from './_write.mjs';

test('R3b file_move: the same answers and the same trees', { timeout: 180000 }, async t => {
  await scene(t, {}, async (c, { ts }) => {
    await each(c, [
      ['a file into new folders', 'file_move', { source: 'sub/04.txt', destination: 'moved/deep/04.txt' }, 'ok'],
      ['onto a file', 'file_move', { source: 'moved/deep/04.txt', destination: 'a.txt' }, 'err'],
      ['onto a file, replacing it', 'file_move', { source: 'moved/deep/04.txt', destination: 'notes.md', overwrite: true }, 'ok'],
      ['replacing nothing', 'file_move', { source: 'notes.md', destination: 'moved/notes.md', overwrite: true }, 'ok'],
      ['onto itself', 'file_move', { source: 'a.txt', destination: 'a.txt' }, 'err'],
      ['onto itself, spelt another way', 'file_move', { source: 'a.txt', destination: './sub/../a.txt', overwrite: true }, 'err'],
      ['only the case of a file name', 'file_move', { source: 'Mixed Case/File.TXT', destination: 'Mixed Case/file.txt' }, 'ok'],
      ['only the case of a folder name', 'file_move', { source: 'Mixed Case', destination: 'mixed case' }, 'ok'],
      ['a folder', 'file_move', { source: 'dir-full', destination: 'moved/dir-full' }, 'ok'],
      ['a folder into itself', 'file_move', { source: 'moved', destination: 'moved/inner/moved' }, 'err'],
      ['a file under itself', 'file_move', { source: 'a.txt', destination: 'a.txt/x' }, 'err'],
      ['nothing', 'file_move', { source: 'nope', destination: 'x' }, 'err'],
      ['a folder onto a folder', 'file_move', { source: 'moved/dir-full', destination: 'empty-dir' }, 'err'],
      ['a folder onto a folder, replacing it', 'file_move', { source: 'moved/dir-full', destination: 'empty-dir', overwrite: true }, 'ok'],
      ['a file onto a folder with files, replacing it', 'file_move', { source: 'crlf.txt', destination: 'empty-dir', overwrite: true }, 'ok'],
      ['a link that stays inside', 'file_move', { source: 'link-in', destination: 'moved/link-in' }, 'ok'],
      ['cyrillic and a space', 'file_move', { source: 'данные/файл.txt', destination: 'данные/новый файл.txt' }, 'ok'],
      ['absolute', 'file_move', f => ({ source: f.at('bom.txt'), destination: '/' + f.at('moved', 'bom.txt') }), 'ok'],
      ['a read-only file', 'file_move', { source: 'ro.txt', destination: 'moved/ro.txt' }, 'ok'],
      ['an extra argument', 'file_move', { source: 'long.txt', destination: 'moved/long.txt', extra: true }, 'ok'],
      // The name moves, the file stays one file with two names (AC13).
      ['a file with two names', 'file_move', { source: 'twin.txt', destination: 'moved/twin.txt' }, 'ok'],
      ['a link that leaves', 'file_move', { source: 'link-out', destination: 'moved/link-out' }, 'err'],
      ['a link that leads nowhere', 'file_move', { source: 'link-gone', destination: 'moved/link-gone' }, 'err'],
      ['out', 'file_move', { source: 'a.txt', destination: '../a.txt' }, 'err'],
      ['out through a link', 'file_move', { source: 'a.txt', destination: 'link-out/a.txt' }, 'err'],
      ['in from outside', 'file_move', f => ({ source: path.join(f.outside, 'sentinel.txt'), destination: 'sentinel.txt' }), 'err'],
      ['in through a link', 'file_move', { source: 'link-out/sentinel.txt', destination: 'sentinel.txt' }, 'err'],
      ['.env away', 'file_move', { source: '.env', destination: 'env.txt' }, 'err'],
      ['onto .env', 'file_move', { source: 'a.txt', destination: '.env', overwrite: true }, 'err'],
      ['a folder that holds a protected file', 'file_move', { source: 'owner-data', destination: 'owner-moved' }, 'err'],
      ['a protected folder', 'file_move', { source: 'vault', destination: 'vault-moved' }, 'err'],
      ['the settings folder', 'file_move', { source: '.fixture-settings', destination: 'settings-moved' }, 'err'],
      ['into a protected folder', 'file_move', { source: 'a.txt', destination: 'vault/a.txt' }, 'err'],
      ['the root', 'file_move', { source: '.', destination: 'inner' }, 'err'],
      ['no arguments', 'file_move', undefined, 'err'],
      ['no destination', 'file_move', { source: 'a.txt' }, 'err'],
      ['an empty source', 'file_move', { source: '', destination: 'x' }, 'err'],
      ['a flag that is not one', 'file_move', { source: 'a.txt', destination: 'b.txt', overwrite: 'yes' }, 'err'],
    ]);
    assert.equal(await text(ts.f, 'a.txt'), 'Привет, ёж!\n');
    assert.equal(await text(ts.f, 'moved', 'notes.md'), 'four');
    assert.equal(await text(ts.f, 'empty-dir'), 'a\r\nb\r\n');
    assert.deepEqual(await fs.readdir(ts.f.at('mixed case')), ['file.txt']);
    assert.equal(await text(ts.f, 'moved', 'link-in', 'deep', '05.txt'), 'five', 'the link no longer leads where it led');
    assert.equal(await fs.readFile(path.join(ts.f.outside, 'sentinel.txt'), 'utf8'), 'OUTSIDE_ONLY');
    assert.deepEqual(await beyond(ts.f), ['sentinel.txt', 'twin.txt'], 'something moved across the root');
    const left = (await shot(ts.f)).map(entry => entry.path).filter(name => name.includes('.mcp-backup-'));
    assert.deepEqual(left, [], 'what was replaced was left behind');
  });
});


test('R3b file_delete and the working folder: the same answers and the same trees', { timeout: 180000 }, async t => {
  await scene(t, {}, async (c, { ts }) => {
    await each(c, [
      ['a file', 'file_delete', { path: 'a.txt' }, 'ok'],
      ['the same file again', 'file_delete', { path: 'a.txt' }, 'err'],
      ['a file, with the flag of folders', 'file_delete', { path: 'notes.md', recursive: true }, 'ok'],
      ['a folder without the flag', 'file_delete', { path: 'dir-full' }, 'err'],
      ['an empty folder without the flag', 'file_delete', { path: 'empty-dir' }, 'err'],
      ['a folder', 'file_delete', { path: 'dir-full', recursive: true }, 'ok'],
      ['an empty folder', 'file_delete', { path: 'empty-dir', recursive: true }, 'ok'],
      ['nothing', 'file_delete', { path: 'nope' }, 'err'],
      ['a link that stays inside', 'file_delete', { path: 'link-in' }, 'ok'],
      ['a read-only file', 'file_delete', { path: 'ro.txt' }, 'ok'],
      ['one name of a file with two', 'file_delete', { path: 'twin.txt' }, 'ok'],
      ['cyrillic', 'file_delete', { path: 'данные', recursive: true }, 'ok'],
      ['.env.example', 'file_delete', { path: '.env.example' }, 'ok'],
      ['an extra argument', 'file_delete', { path: 'crlf.txt', extra: true }, 'ok'],
      ['a link that leaves', 'file_delete', { path: 'link-out' }, 'err'],
      ['through a link that leaves', 'file_delete', { path: 'link-out/sentinel.txt' }, 'err'],
      ['a link that leads nowhere', 'file_delete', { path: 'link-gone' }, 'err'],
      ['outside', 'file_delete', f => ({ path: path.join(f.outside, 'sentinel.txt') }), 'err'],
      ['up', 'file_delete', { path: '..', recursive: true }, 'err'],
      ['the root', 'file_delete', { path: '.', recursive: true }, 'err'],
      ['the root by its path', 'file_delete', f => ({ path: f.root, recursive: true }), 'err'],
      ['.env', 'file_delete', { path: '.env' }, 'err'],
      ['a protected file', 'file_delete', { path: 'owner-data/locked.txt' }, 'err'],
      ['a folder that holds a protected file', 'file_delete', { path: 'owner-data', recursive: true }, 'err'],
      ['a protected folder', 'file_delete', { path: 'vault', recursive: true }, 'err'],
      ['the settings folder', 'file_delete', { path: '.fixture-settings', recursive: true }, 'err'],
      ['the audit file', 'file_delete', { path: AUDIT }, 'err'],
      ['no arguments', 'file_delete', undefined, 'err'],
      ['an empty path', 'file_delete', { path: '' }, 'err'],
      ['a flag that is not one', 'file_delete', { path: 'bom.txt', recursive: 'yes' }, 'err'],
      // A path that does not start at a drive is counted from the working folder and from nowhere else (AC10).
      ['into a working folder', 'workspace_set_cwd', { path: 'sub/deep' }, 'ok'],
      ['write from it', 'file_write', { path: 'rel.txt', data: 'r' }, 'ok'],
      ['write a name the root has too', 'file_write', { path: 'ordinary.txt', data: 'local' }, 'ok'],
      ['replace a name only the root has', 'file_replace', { path: 'bom.txt', target: 'bom', replacement: 'BOM' }, 'err'],
      ['make a folder from it', 'file_mkdir', { path: 'm' }, 'ok'],
      ['move from it', 'file_move', { source: 'rel.txt', destination: 'm/rel2.txt' }, 'ok'],
      ['move a name only the root has', 'file_move', { source: 'long.txt', destination: 'long2.txt' }, 'err'],
      ['delete from it', 'file_delete', { path: '05.txt' }, 'ok'],
      ['delete a name only the root has', 'file_delete', { path: 'long.txt' }, 'err'],
      ['where it is', 'workspace_get_cwd', {}, 'ok'],
    ]);
    assert.match(await text(ts.f, 'ordinary.txt'), /конец$/, 'a write from the working folder landed in the root');
    assert.equal(await text(ts.f, 'sub', 'deep', 'ordinary.txt'), 'local');
    assert.equal(await text(ts.f, 'sub', 'deep', 'm', 'rel2.txt'), 'r');
    assert.equal(await text(ts.f, 'bom.txt'), '\ufeffbom');
    // The tree that holds the working folder goes: the working folder is the root again.
    await c.both('the tree of the working folder', 'file_delete', f => ({ path: f.at('sub'), recursive: true }), 'ok');
    const where = await c.both('where it is now', 'workspace_get_cwd', {}, 'ok');
    assert.equal(JSON.parse(where.result.content[0].text).cwd, '<ROOT>');
    await c.both('write from the root again', 'file_write', { path: 'back.txt', data: 'b' }, 'ok');
    assert.equal(await text(ts.f, 'back.txt'), 'b');
    assert.equal(await fs.readFile(path.join(ts.f.outside, 'twin.txt'), 'utf8'), 'two names');
    assert.equal(await fs.readFile(path.join(ts.f.outside, 'sentinel.txt'), 'utf8'), 'OUTSIDE_ONLY');
    for (const name of ['.env', 'owner-data/locked.txt', 'vault/secret.txt']) assert.equal(await text(ts.f, name), PRIVATE);
  });
});


// One file_mkdir of a path 1000 folders deep used to end the Rust server: a call frame a level. That depth
// takes minutes here, because Windows opens a long path slowly; the stack itself is tested in Rust, on a
// small one (files/tests.rs). This is the same work on both servers at a depth that takes seconds.
test('R3b: a deep tree is searched, listed, made and removed alike, and the server lives on', { timeout: 170000 }, async t => {
  await scene(t, {}, async (c, sides) => {
    const depth = 250, seen = {};
    for (const side of ['ts', 'rust']) {
      const { f, client } = sides[side];
      const deep = '\\\\?\\' + f.at('deep') + '\\a'.repeat(depth);
      await fs.mkdir(deep, { recursive: true });
      await fs.writeFile(deep + '\\leaf.txt', 'needle');
      const how = [];
      for (const [name, args] of [
        ['file_search', { path: 'deep', pattern: 'leaf.*' }],
        ['file_list', { path: 'deep', recursive: true, max_entries: 5 }],
        ['file_mkdir', { path: 'made-deep' + '/b'.repeat(depth) }],
        ['file_delete', { path: 'made-deep', recursive: true }],
        ['file_delete', { path: 'deep', recursive: true }],
        ['file_stat', { path: '.' }],
      ]) how.push(name + ' ' + kind(await ask(client, name, args).catch(() => ({ thrown: true }))));
      const left = await fs.stat(f.at('deep')).then(() => true, () => false);
      seen[side] = { how, left };
      await fs.rm('\\\\?\\' + f.at('deep'), { recursive: true, force: true });
      await fs.rm('\\\\?\\' + f.at('made-deep'), { recursive: true, force: true });
    }
    assert.equal(seen.rust.how.at(-1), 'file_stat ok', 'the Rust server did not live through a deep tree');
    assert.deepEqual(seen.rust, seen.ts);
  }, true);
});
