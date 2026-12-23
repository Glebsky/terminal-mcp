// SPEC-025 AC2: the guard names Electron when it comes back and is silent without it.
import test from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { electronFindings } from '../scripts/electron-guard.mjs';

const clean = { 'package.json': '{"devDependencies":{"vite":"1"}}', 'package-lock.json': '{"packages":{"node_modules/vite":{}}}' };
const read = (files) => (name) => files[name];

test('a repository without Electron has no findings', () => {
  assert.deepEqual(electronFindings(Object.keys(clean), read(clean)), []);
});

test('the package, the main field, the lock entry and the paths each give a finding', () => {
  const bad = { ...clean, 'package.json': '{"main":"dist-desktop/main/index.js","devDependencies":{"electron":"45"}}', 'package-lock.json': '{"packages":{"node_modules/electron-builder":{}}}' };
  const found = electronFindings([...Object.keys(bad), 'desktop/src/main/index.ts', 'electron-builder.yml'], read(bad));
  assert.equal(found.length, 5, found.join('\n'));
});

test('the real repository passes check-tracked', () => {
  const out = execFileSync(process.execPath, ['scripts/check-tracked.mjs'], { encoding: 'utf8' });
  assert.match(out, /no forbidden/);
});