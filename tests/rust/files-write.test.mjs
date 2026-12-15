// SPEC-011 R3b: the catalog, file_mkdir and file_write against the TS oracle. The stand is in _write.mjs.
import test from 'node:test';
import assert from 'node:assert/strict';
import { once } from 'node:events';
import fs from 'node:fs/promises';
import path from 'node:path';
import { MARKER, stopNative, ask, kind } from './_pair.mjs';
import { connect, toolContract } from '../conformance/_client.mjs';
import { TOOLS, contract, PRIVATE, BS, AUDIT, shot, deep, said, scene, each, text, beyond, hold } from './_write.mjs';

test('R3b: the catalog is the eleven implemented tools, described as the TS server describes them', { timeout: 60000 }, async t => {
  await scene(t, {}, async (c, { ts, rust }) => {
    const locked = TOOLS.map(name => contract.find(tool => tool.name === name));
    assert.equal(locked.includes(undefined), false, 'the locked contract does not hold every tool of this step');
    const described = (await toolContract(ts.client)).filter(tool => TOOLS.includes(tool.name));
    assert.deepEqual(described, [...locked].sort((l, r) => (l.name < r.name ? -1 : 1)), 'the locked contract no longer matches the TS server');
    assert.deepEqual((await ts.client.listTools()).tools.map(tool => tool.name).filter(name => TOOLS.includes(name)), TOOLS);
    // Since R4 the Rust server has the whole catalog; R3b checks its file tools, in the TS order.
    const offered = (await rust.client.listTools()).tools.map(tool => tool.name);
    assert.deepEqual(offered, (await ts.client.listTools()).tools.map(tool => tool.name), 'the Rust server lists other tools than the TS server');
    assert.deepEqual(offered.filter(name => TOOLS.includes(name)), TOOLS);
    assert.deepEqual((await toolContract(rust.client)).filter(tool => TOOLS.includes(tool.name)), described, 'the Rust server describes a tool differently from the TS server');
  });
});


test('R3b file_mkdir: the same answers and the same trees', { timeout: 120000 }, async t => {
  await scene(t, {}, async (c, { ts }) => {
    await each(c, [
      ['nested', 'file_mkdir', { path: 'made/one/two' }, 'ok'],
      ['existing', 'file_mkdir', { path: 'made/one' }, 'ok'],
      ['the working folder', 'file_mkdir', { path: '.' }, 'ok'],
      ['absolute', 'file_mkdir', f => ({ path: f.at('made', 'abs') }), 'ok'],
      ['slash before the drive', 'file_mkdir', f => ({ path: '/' + f.at('made', 'slashed') }), 'ok'],
      ['spaces around', 'file_mkdir', { path: '  made/trimmed  ' }, 'ok'],
      ['backslashes', 'file_mkdir', { path: ['made', 'back', 'slash'].join(BS) }, 'ok'],
      ['cyrillic and a space', 'file_mkdir', { path: 'новая папка/внутри' }, 'ok'],
      ['through a link that stays inside', 'file_mkdir', { path: 'link-in/made' }, 'ok'],
      ['beside a protected file', 'file_mkdir', { path: 'owner-data/new' }, 'ok'],
      ['an extra argument', 'file_mkdir', { path: 'made/extra', extra: true }, 'ok'],
      ['a link that stays inside', 'file_mkdir', { path: 'link-in' }, 'ok'],
      ['a name Windows keeps for a device', 'file_mkdir', { path: 'made/NUL/inner' }, 'ok'],
      ['a dot and a space at the end of a name', 'file_mkdir', { path: 'made/dot./sp /end' }, 'ok'],
      ['where a file is', 'file_mkdir', { path: 'a.txt' }, 'err'],
      ['under a file', 'file_mkdir', { path: 'a.txt/x' }, 'err'],
      ['up', 'file_mkdir', { path: '../made' }, 'err'],
      ['outside', 'file_mkdir', f => ({ path: path.join(f.outside, 'made') }), 'err'],
      ['through a link that leaves', 'file_mkdir', { path: 'link-out/made' }, 'err'],
      ['through a link that leads nowhere', 'file_mkdir', { path: 'link-gone/made' }, 'err'],
      ['.env', 'file_mkdir', { path: '.env' }, 'err'],
      ['.env.new', 'file_mkdir', { path: '.env.new' }, 'err'],
      ['in the settings folder', 'file_mkdir', { path: '.fixture-settings/new' }, 'err'],
      ['in a protected folder', 'file_mkdir', { path: 'vault/new' }, 'err'],
      ['no arguments', 'file_mkdir', undefined, 'err'],
      ['no path', 'file_mkdir', {}, 'err'],
      ['an empty path', 'file_mkdir', { path: '' }, 'err'],
      ['a number', 'file_mkdir', { path: 5 }, 'err'],
    ]);
    assert.equal((await fs.stat(ts.f.at('sub', 'made'))).isDirectory(), true, 'the folder was not made where the link leads');
    assert.deepEqual(await beyond(ts.f), ['sentinel.txt', 'twin.txt'], 'something was made outside the root');
  });
});


test('R3b file_write: the same answers and the same trees', { timeout: 180000 }, async t => {
  await scene(t, {}, async (c, { ts }) => {
    await each(c, [
      ['a new file in new folders', 'file_write', { path: 'w/new/file.txt', data: 'hello' }, 'ok'],
      ['over it', 'file_write', { path: 'w/new/file.txt', data: 'HELLO world' }, 'ok'],
      ['append', 'file_write', { path: 'w/new/file.txt', data: '!\n', append: true }, 'ok'],
      ['append to nothing', 'file_write', { path: 'w/appended.txt', data: 'x', append: true }, 'ok'],
      ['base64', 'file_write', { path: 'w/bin.dat', data: 'AP+AQQ==', encoding: 'base64' }, 'ok'],
      ['base64 of the other alphabet, unpadded', 'file_write', { path: 'w/url.dat', data: 'AP-AQQ', encoding: 'base64' }, 'ok'],
      ['base64 with spaces', 'file_write', { path: 'w/spaced.dat', data: ' AP+A QQ==\n', encoding: 'base64' }, 'ok'],
      ['base64 that is not', 'file_write', { path: 'w/odd.dat', data: '@@not base64!!', encoding: 'base64' }, 'ok'],
      ['nothing', 'file_write', { path: 'w/empty.txt', data: '' }, 'ok'],
      ['a mark, CRLF and cyrillic', 'file_write', { path: 'a.txt', data: '\ufeffстрока\r\nвторая' }, 'ok'],
      ['absolute', 'file_write', f => ({ path: f.at('w', 'abs.txt'), data: 'abs' }), 'ok'],
      ['slash before the drive', 'file_write', f => ({ path: '/' + f.at('w', 'slashed.txt'), data: 's' }), 'ok'],
      ['spaces around', 'file_write', { path: '  w/trimmed.txt  ', data: 't' }, 'ok'],
      ['backslashes', 'file_write', { path: ['w', 'back', 'slash.txt'].join(BS), data: 'b' }, 'ok'],
      ['cyrillic and a space', 'file_write', { path: 'данные/новый файл.txt', data: 'новый' }, 'ok'],
      ['a dot at the end', 'file_write', { path: 'w/dot.', data: 'dot' }, 'ok'],
      ['a device name', 'file_write', { path: 'w/NUL', data: 'nul' }, 'ok'],
      ['through a link that stays inside', 'file_write', { path: 'link-in/via.txt', data: 'v' }, 'ok'],
      ['beside a protected file', 'file_write', { path: 'owner-data/free.txt', data: 'free' }, 'ok'],
      ['.env.example', 'file_write', { path: '.env.example', data: 'EXAMPLE=1\n' }, 'ok'],
      ['an extra argument', 'file_write', { path: 'w/extra.txt', data: 'e', extra: true }, 'ok'],
      ['base64 that goes on after its padding', 'file_write', { path: 'w/pad.dat', data: 'QQ==QUJD', encoding: 'base64' }, 'ok'],
      ['base64 with a letter that is not Latin', 'file_write', { path: 'w/wide.dat', data: 'QUJ\u0141', encoding: 'base64' }, 'ok'],
      ['base64 of one letter', 'file_write', { path: 'w/one.dat', data: 'Q', encoding: 'base64' }, 'ok'],
      ['append nothing to nothing', 'file_write', { path: 'w/none-appended.txt', data: '', append: true }, 'ok'],
      // One file with two names: an append reaches both, a swap leaves the other name what it was (AC13).
      ['append to a file with two names', 'file_write', { path: 'twin.txt', data: ' and more', append: true }, 'ok'],
      ['over a file with two names', 'file_write', { path: 'twin.txt', data: 'one name now' }, 'ok'],
      ['over a read-only file', 'file_write', { path: 'ro.txt', data: 'rw' }, 'err'],
      ['where a folder is', 'file_write', { path: 'sub', data: 'x' }, 'err'],
      ['append where a folder is', 'file_write', { path: 'sub', data: 'x', append: true }, 'err'],
      ['append nothing where a folder is', 'file_write', { path: 'sub', data: '', append: true }, 'ok'],
      ['append to a read-only file', 'file_write', { path: 'ro.txt', data: 'x', append: true }, 'err'],
      ['where a link to a folder is', 'file_write', { path: 'link-in', data: 'x' }, 'err'],
      ['.env with a dot at the end', 'file_write', { path: '.env.', data: 'x' }, 'err'],
      ['the unnamed stream of .env', 'file_write', { path: '.env::$DATA', data: 'x' }, 'err'],
      ['append to the unnamed stream of .env', 'file_write', { path: '.env::$DATA', data: 'x', append: true }, 'err'],
      ['a named stream of .env', 'file_write', { path: '.env:other', data: 'x' }, 'err'],
      ['under a file', 'file_write', { path: 'ordinary.txt/x', data: 'x' }, 'err'],
      ['up', 'file_write', { path: '../x.txt', data: 'x' }, 'err'],
      ['outside', 'file_write', f => ({ path: path.join(f.outside, 'x.txt'), data: 'x' }), 'err'],
      ['outside, over a file', 'file_write', f => ({ path: path.join(f.outside, 'sentinel.txt'), data: 'x' }), 'err'],
      ['through a link that leaves', 'file_write', { path: 'link-out/x.txt', data: 'x' }, 'err'],
      ['through a link that leaves, over a file', 'file_write', { path: 'link-out/sentinel.txt', data: 'x', append: true }, 'err'],
      ['through a link that leads nowhere', 'file_write', { path: 'link-gone/x.txt', data: 'x' }, 'err'],
      ['.env', 'file_write', { path: '.env', data: 'x' }, 'err'],
      ['.ENV, append', 'file_write', { path: '.ENV', data: 'x', append: true }, 'err'],
      ['.env.local', 'file_write', { path: '.env.local', data: 'x' }, 'err'],
      ['.env.other', 'file_write', { path: '.env.other', data: 'x' }, 'err'],
      ['a stream of .env', 'file_write', { path: '.env::$DATA', data: 'x' }, 'err'],
      ['in the settings folder', 'file_write', { path: '.fixture-settings/x.txt', data: 'x' }, 'err'],
      ['a protected file', 'file_write', { path: 'owner-data/locked.txt', data: 'x' }, 'err'],
      ['in a protected folder', 'file_write', { path: 'vault/x.txt', data: 'x' }, 'err'],
      ['the audit file', 'file_write', { path: AUDIT, data: 'x', append: true }, 'err'],
      ['no arguments', 'file_write', undefined, 'err'],
      ['no data', 'file_write', { path: 'w/none.txt' }, 'err'],
      ['data that is not text', 'file_write', { path: 'w/none.txt', data: 5 }, 'err'],
      ['an unknown encoding', 'file_write', { path: 'w/none.txt', data: 'x', encoding: 'hex' }, 'err'],
      ['append that is not a flag', 'file_write', { path: 'w/none.txt', data: 'x', append: 'yes' }, 'err'],
      ['an empty path', 'file_write', { path: '', data: 'x' }, 'err'],
    ]);
    assert.equal(await text(ts.f, 'w', 'new', 'file.txt'), 'HELLO world!\n');
    assert.deepEqual(await fs.readFile(ts.f.at('w', 'bin.dat')), Buffer.from([0x00, 0xff, 0x80, 0x41]));
    assert.equal(await text(ts.f, 'a.txt'), '\ufeffстрока\r\nвторая');
    assert.equal(await text(ts.f, 'sub', 'via.txt'), 'v');
    assert.equal(await text(ts.f, 'twin.txt'), 'one name now');
    assert.equal(await fs.readFile(path.join(ts.f.outside, 'twin.txt'), 'utf8'), 'two names and more');
    assert.equal(await fs.readFile(path.join(ts.f.outside, 'sentinel.txt'), 'utf8'), 'OUTSIDE_ONLY');
    assert.deepEqual(await beyond(ts.f), ['sentinel.txt', 'twin.txt'], 'something was written outside the root');
    for (const name of ['.env', '.env.local', 'owner-data/locked.txt', 'vault/secret.txt']) assert.equal(await text(ts.f, name), PRIVATE);
    const left = (await shot(ts.f)).map(entry => entry.path).filter(name => /\.tmp$/.test(name));
    assert.deepEqual(left, [], 'a temporary file was left behind');
    // The refusals are recorded for the owner, and what was written is not in the record.
    const record = await c.trail('ts');
    assert.ok(record.filter(line => line.action === 'protected_denied').length >= 9, 'the oracle recorded no refusals to compare');
    assert.deepEqual(record.find(line => line.action === 'file_write'), { action: 'file_write', path: '<ROOT>' + BS + 'w' + BS + 'new' + BS + 'file.txt', bytes: 5, appended: false });
  });
});


test('R3b: MAX_FILE_BYTES caps a write, a file to replace in and the result of a replace', { timeout: 120000 }, async t => {
  await scene(t, { MAX_FILE_BYTES: '64' }, async (c, { ts }) => {
    await each(c, [
      ['as much as the cap', 'file_write', { path: 'cap.txt', data: 'y'.repeat(64) }, 'ok'],
      ['one byte more', 'file_write', { path: 'over.txt', data: 'y'.repeat(65) }, 'err'],
      ['one byte more, appended', 'file_write', { path: 'cap.txt', data: 'y'.repeat(65), append: true }, 'err'],
      ['bytes, not characters', 'file_write', { path: 'over.txt', data: 'é'.repeat(33) }, 'err'],
      ['bytes, not the text of base64', 'file_write', { path: 'over.txt', data: Buffer.alloc(65).toString('base64'), encoding: 'base64' }, 'err'],
      ['base64 that fits', 'file_write', { path: 'fits.dat', data: Buffer.alloc(64, 7).toString('base64'), encoding: 'base64' }, 'ok'],
      ['a result as large as the cap', 'file_replace', { path: 'notes.md', target: 'one', replacement: 'o'.repeat(49) }, 'ok'],
      ['a result one byte larger', 'file_replace', { path: 'notes.md', target: 'three', replacement: 'threes' }, 'err'],
      // An append is not counted against what the file already holds: the file grows past the cap.
      ['an append past the cap', 'file_write', { path: 'cap.txt', data: 'z', append: true }, 'ok'],
      ['a file larger than the cap', 'file_replace', { path: 'cap.txt', target: 'z', replacement: '' }, 'err'],
      ['a planted file larger than the cap', 'file_replace', { path: 'long.txt', target: 'x', replacement: 'y', allow_multiple: true }, 'err'],
    ]);
    assert.equal((await fs.stat(ts.f.at('cap.txt'))).size, 65);
    assert.equal((await fs.stat(ts.f.at('notes.md'))).size, 64);
    await assert.rejects(fs.stat(ts.f.at('over.txt')), 'a write over the cap left a file');
  });
});



// Inherited from TS and repeated: the whole file is written beside the name first, and beside `a:b` that
// is a stream of the file `.a`. The rename is refused, the stream is removed, and the empty file `.a` stays.
test('R3b: a write to a named stream of a file is refused on both servers and leaves the same behind', { timeout: 120000 }, async t => {
  await scene(t, {}, async (c, sides) => {
    const seen = {};
    for (const side of ['ts', 'rust']) {
      const { f, client } = sides[side];
      const before = await fs.readFile(f.at('ordinary.txt'), 'utf8');
      const reply = deep(await ask(client, 'file_write', { path: 'ordinary.txt:other', data: 'x' }), c.plain[side]);
      const left = await fs.stat(f.at('.ordinary.txt')).then(s => s.size, () => null);
      const stream = await fs.readFile(f.at('ordinary.txt:other'), 'utf8').catch(() => null);
      seen[side] = { how: kind(reply), told: said(reply).replace(/\.\d+\.[0-9a-f]+\.tmp/, '.N.tmp'), same: (await fs.readFile(f.at('ordinary.txt'), 'utf8')) === before, left, stream };
    }
    assert.equal(seen.ts.how, 'err');
    assert.match(seen.ts.told, /EINVAL/);
    assert.deepEqual({ same: seen.ts.same, stream: seen.ts.stream }, { same: true, stream: null }, 'the file or a stream of it was changed');
    assert.deepEqual(seen.rust, seen.ts);
  }, true);
});


// A review read the order of the complaints off the contract file, where the fields are sorted. The
// reference complains in the order of its own schema, and so must the Rust server.
test('R3b: when every argument is wrong at once, both servers complain alike', { timeout: 120000 }, async t => {
  await scene(t, {}, async c => {
    await each(c, [
      ['file_read', 'file_read', { path: 1, encoding: 'x', offset: -1, length: 0 }, 'err'],
      ['file_write', 'file_write', { path: 1, data: 2, encoding: 'x', append: 'y' }, 'err'],
      ['file_replace', 'file_replace', { path: 1, target: '', replacement: 3, allow_multiple: 'y' }, 'err'],
      ['file_search', 'file_search', { path: 1, pattern: 2, query: 3, case_sensitive: 'y', max_results: 0 }, 'err'],
      ['file_list', 'file_list', { path: 1, recursive: 'y', max_entries: 0, offset: -1 }, 'err'],
      ['file_stat', 'file_stat', { path: '' }, 'err'],
      ['file_mkdir', 'file_mkdir', {}, 'err'],
      ['file_move', 'file_move', { source: 1, destination: '', overwrite: 'y' }, 'err'],
      ['file_delete', 'file_delete', { path: 1, recursive: 'y' }, 'err'],
      ['workspace_set_cwd', 'workspace_set_cwd', { path: 1 }, 'err'],
    ]);
  });
});
