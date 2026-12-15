// SPEC-020 FR-1, FR-2: the tag is vX.Y.Z, equals package.json, and the Cargo workspaces say the same;
// the tagged commit lies in one of the release branches. Fails with the name of the file that differs.
//   node scripts/release/check-version.mjs <tag> [--no-branch]
import fs from 'node:fs';
import { execFileSync } from 'node:child_process';

const BRANCHES = ['master', 'spec-021-agent-swarm'];
const tag = process.argv[2] || process.env.GITHUB_REF_NAME || '';
const fail = (message) => {
  console.log(`::error::${message}`);
  process.exit(1);
};

if (!/^v\d+\.\d+\.\d+$/.test(tag)) fail(`tag "${tag}" is not vX.Y.Z`);
const version = tag.slice(1);

const pkg = JSON.parse(fs.readFileSync('package.json', 'utf8')).version;
if (pkg !== version) fail(`package.json has ${pkg}, the tag ${tag}`);

for (const file of ['Cargo.toml', 'shell/Cargo.toml']) {
  const text = fs.readFileSync(file, 'utf8');
  const section = text.split(/^\[workspace\.package\]\s*$/m)[1];
  const found = section && section.split(/^\[/m)[0].match(/^version\s*=\s*"([^"]+)"/m);
  if (!found) fail(`${file} has no [workspace.package] version`);
  if (found[1] !== version) fail(`${file} has ${found[1]}, the tag ${tag}`);
}

// SPEC-020, second slice: the description for the MCP Registry says the same version.
if (fs.existsSync('server.json')) {
  const listed = JSON.parse(fs.readFileSync('server.json', 'utf8')).version;
  if (listed !== version) fail(`server.json has ${listed}, the tag ${tag}`);
}

const tauri = JSON.parse(fs.readFileSync('shell/app/tauri.conf.json', 'utf8')).version;
if (tauri !== '../../package.json' && tauri !== version) fail(`shell/app/tauri.conf.json has ${tauri}, the tag ${tag}`);

if (!process.argv.includes('--no-branch')) {
  const git = (...args) => execFileSync('git', args, { encoding: 'utf8' }).trim();
  const commit = git('rev-parse', `${tag}^{commit}`);
  const inside = BRANCHES.filter((branch) => {
    try {
      execFileSync('git', ['merge-base', '--is-ancestor', commit, `origin/${branch}`], { stdio: 'ignore' });
      return true;
    } catch {
      return false;
    }
  });
  if (!inside.length) fail(`${tag} (${commit.slice(0, 7)}) is in none of ${BRANCHES.join(', ')}`);
  console.log(`${tag} = ${version}, commit ${commit.slice(0, 7)} in ${inside.join(', ')}`);
} else {
  console.log(`${tag} = ${version}`);
}
