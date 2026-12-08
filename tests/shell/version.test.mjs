// SPEC-012 AC13: the version has one source, package.json. Every other place either repeats it and is
// compared here, or reads it at build time; the window's code holds no number written by hand.
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs/promises';

const read = (path) => fs.readFile(new URL(`../../${path}`, import.meta.url), 'utf8');
const { version } = JSON.parse(await read('package.json'));
const workspaceVersion = (toml) => /\[workspace\.package\][^[]*?^version = "([^"]+)"/ms.exec(toml)?.[1];

test('package.json has a version of three numbers', () => {
  assert.match(version, /^\d+\.\d+\.\d+$/);
});

test('the lock file, the Cargo workspace of the server and that of the shell repeat it', async () => {
  const lock = JSON.parse(await read('package-lock.json'));
  assert.equal(lock.version, version, 'package-lock.json');
  assert.equal(lock.packages[''].version, version, 'package-lock.json, the root package');
  assert.equal(workspaceVersion(await read('Cargo.toml')), version, 'Cargo.toml');
  assert.equal(workspaceVersion(await read('shell/Cargo.toml')), version, 'shell/Cargo.toml');
  for (const crate of ['shell/app/Cargo.toml', 'shell/manager/Cargo.toml', 'crates/server/Cargo.toml']) {
    assert.match(await read(crate), /^version\.workspace = true$/m, crate);
  }
});

test('the Tauri configuration reads the version from package.json', async () => {
  const config = JSON.parse(await read('shell/app/tauri.conf.json'));
  assert.equal(config.version, '../../package.json');
});

test('the window shows the version of the build, not a number written in its code', async () => {
  const vite = await read('vite.config.ts');
  assert.match(vite, /__APP_VERSION__:\s*JSON\.stringify\(/, 'vite.config.ts defines __APP_VERSION__');
  assert.match(vite, /package\.json/, 'vite.config.ts reads package.json');
  assert.match(await read('desktop/src/renderer/components/TitleBar.tsx'), /v\{__APP_VERSION__\}/);
  const sources = (await fs.readdir(new URL('../../desktop/src/renderer/', import.meta.url), { recursive: true })).filter((name) => /\.(tsx?|css)$/.test(name));
  assert.ok(sources.length > 10, 'the sources of the interface were found');
  for (const name of sources) {
    assert.doesNotMatch(await read(`desktop/src/renderer/${name.replaceAll('\\', '/')}`), /\bv\d+\.\d+\.\d+\b/, `${name} holds a version written by hand`);
  }
});

test('both servers answer /health with the version of their build', async () => {
  assert.match(await read('src/server.ts'), /\.\.\/package\.json/);
  assert.match(await read('crates/server/src/main.rs'), /"version":\s*env!\("CARGO_PKG_VERSION"\)/);
});
