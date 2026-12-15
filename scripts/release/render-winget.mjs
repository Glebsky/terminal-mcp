// SPEC-020, second slice: the winget manifests of one published release, for the first submission by
// hand (komac new or wingetcreate). The hash is taken from SHA256SUMS of the release, never typed.
//   node scripts/release/render-winget.mjs <vX.Y.Z> <path of SHA256SUMS> [out folder]
import fs from 'node:fs';
import path from 'node:path';

const [tag, sums, out = 'winget-out'] = process.argv.slice(2);
const fail = (message) => {
  console.error(message);
  process.exit(1);
};
if (!/^v\d+\.\d+\.\d+$/.test(tag || '')) fail('usage: render-winget.mjs <vX.Y.Z> <SHA256SUMS> [out]');
const version = tag.slice(1);
const pkg = JSON.parse(fs.readFileSync('package.json', 'utf8')).version;
if (pkg !== version) fail(`package.json has ${pkg}, the tag ${tag}`);
const installer = `MCP-Terminal-Shell-${version}-setup.exe`;
const line = fs.readFileSync(sums, 'utf8').split(/\r?\n/).find((l) => l.endsWith(`  ${installer}`));
const sha = line && line.split(' ')[0];
if (!sha || !/^[0-9a-f]{64}$/.test(sha)) fail(`${installer} is not in ${sums}`);
const folder = path.join(out, 'manifests', 'g', 'Glebsky', 'MCPTerminal', version);
fs.mkdirSync(folder, { recursive: true });
const date = new Date().toISOString().slice(0, 10);
for (const name of fs.readdirSync('packaging/winget')) {
  if (!name.endsWith('.yaml')) continue;
  const text = fs.readFileSync(path.join('packaging/winget', name), 'utf8')
    .replaceAll('{{VERSION}}', version)
    .replaceAll('{{SHA256}}', sha.toUpperCase())
    .replaceAll('{{DATE}}', date);
  if (text.includes('{{')) fail(`${name} has a placeholder left`);
  fs.writeFileSync(path.join(folder, name), text.split('\n').filter((l) => !l.startsWith('#')).join('\n'));
}
console.log(`${folder}: version, installer (${sha}) and locale`);
