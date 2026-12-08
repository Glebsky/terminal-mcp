// Builds the delivery of the shell (SPEC-012 FR-10): an NSIS installer and a portable ZIP, unsigned.
// Beside the program lies `server\`: node.exe of the version the server was tested on, the built TS
// server with its runtime dependencies by package-lock.json, and the Rust server. No Electron inside,
// and no Node has to be installed for the TS server to run.
//
//   node shell/scripts/package.mjs            builds everything into shell/out/
//   node shell/scripts/package.mjs --check    only checks an existing shell/out/
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../../', import.meta.url));
const at = (...parts) => path.join(root, ...parts);
const stage = at('shell', 'stage', 'server');
const out = at('shell', 'out');
const portableName = 'MCP Terminal Shell';
const { version } = JSON.parse(fs.readFileSync(at('package.json'), 'utf8'));

function run(what, program, args, cwd = root) {
  console.log(`\n== ${what}`);
  // npm and npx are .cmd files on Windows; a .cmd is started through the system's own cmd.exe.
  const cmd = /\.cmd$/i.test(program);
  const done = cmd
    ? spawnSync(path.join(process.env.SystemRoot, 'System32', 'cmd.exe'), ['/d', '/s', '/c', `"${[program, ...args].map((part) => (/\s/.test(part) ? `"${part}"` : part)).join(' ')}"`], { cwd, stdio: 'inherit', windowsVerbatimArguments: true })
    : spawnSync(program, args, { cwd, stdio: 'inherit' });
  if (done.error) throw done.error;
  if (done.status !== 0) throw new Error(`${what} ended with ${done.status}`);
}
const npm = path.join(path.dirname(process.execPath), 'npm.cmd');
const size = (target) => {
  const stat = fs.statSync(target);
  if (!stat.isDirectory()) return stat.size;
  return fs.readdirSync(target).reduce((sum, name) => sum + size(path.join(target, name)), 0);
};
const walk = function* (folder) {
  for (const entry of fs.readdirSync(folder, { withFileTypes: true })) {
    const full = path.join(folder, entry.name);
    if (entry.isDirectory()) yield* walk(full); else yield full;
  }
};

function build() {
  run('TS server', npm, ['run', 'build:server']);
  run('interface', npm, ['run', 'build:renderer']);
  run('Rust server, release', 'cargo', ['build', '--release', '--locked', '-p', 'mcp-terminal-server']);

  console.log('\n== stage server\\');
  fs.rmSync(at('shell', 'stage'), { recursive: true, force: true });
  fs.mkdirSync(stage, { recursive: true });
  fs.copyFileSync(process.execPath, path.join(stage, 'node.exe'));
  fs.cpSync(at('dist'), path.join(stage, 'dist'), { recursive: true });
  for (const name of ['package.json', 'package-lock.json', 'LICENSE']) fs.copyFileSync(at(name), path.join(stage, name));
  fs.copyFileSync(at('target', 'release', 'mcp-terminal-server.exe'), path.join(stage, 'mcp-terminal-server.exe'));
  fs.writeFileSync(path.join(stage, 'NODE_VERSION'), process.version + '\n');
  run('runtime dependencies by package-lock.json', npm, ['ci', '--omit=dev', '--ignore-scripts', '--no-audit', '--no-fund'], stage);

  run('shell and installer', npm, ['exec', '--', 'tauri', 'build', '--config', 'tauri.bundle.conf.json', '--', '--locked'], at('shell', 'app'));

  console.log('\n== collect shell/out');
  fs.rmSync(out, { recursive: true, force: true });
  const portable = path.join(out, portableName);
  fs.mkdirSync(portable, { recursive: true });
  const release = at('shell', 'target', 'release');
  fs.copyFileSync(path.join(release, 'mcp-shell-app.exe'), path.join(portable, 'mcp-shell-app.exe'));
  fs.cpSync(stage, path.join(portable, 'server'), { recursive: true });
  // Its presence is what makes the program keep its settings beside itself.
  fs.mkdirSync(path.join(portable, 'MCP Terminal Data'));
  fs.writeFileSync(path.join(portable, 'MCP Terminal Data', 'README.txt'), 'The settings of this portable copy are kept in this folder.\r\n');
  const installers = fs.readdirSync(path.join(release, 'bundle', 'nsis')).filter((name) => name.endsWith('.exe'));
  if (installers.length !== 1) throw new Error(`expected one installer, found ${installers.length}`);
  fs.copyFileSync(path.join(release, 'bundle', 'nsis', installers[0]), path.join(out, `MCP-Terminal-Shell-${version}-setup.exe`));
  const zip = path.join(out, `MCP-Terminal-Shell-${version}-portable.zip`);
  run('portable ZIP', path.join(process.env.SystemRoot, 'System32', 'tar.exe'), ['-a', '-c', '-f', zip, '-C', out, portableName]);
}

function check() {
  const portable = path.join(out, portableName);
  const need = [
    `MCP-Terminal-Shell-${version}-setup.exe`,
    `MCP-Terminal-Shell-${version}-portable.zip`,
    path.join(portableName, 'mcp-shell-app.exe'),
    path.join(portableName, 'server', 'node.exe'),
    path.join(portableName, 'server', 'dist', 'index.js'),
    path.join(portableName, 'server', 'package.json'),
    path.join(portableName, 'server', 'mcp-terminal-server.exe'),
    path.join(portableName, 'server', 'node_modules', '@modelcontextprotocol', 'sdk', 'package.json'),
    path.join(portableName, 'MCP Terminal Data'),
  ];
  const missing = need.filter((name) => !fs.existsSync(path.join(out, name)));
  if (missing.length) throw new Error(`missing in shell/out: ${missing.join(', ')}`);
  const electron = [...walk(portable)].filter((file) => /(^|[\\/])electron([\\/.-]|$)|\.asar$/i.test(path.relative(portable, file)));
  if (electron.length) throw new Error(`Electron found in the delivery: ${electron.slice(0, 5).join(', ')}`);
  const report = {
    version,
    node: fs.readFileSync(path.join(portable, 'server', 'NODE_VERSION'), 'utf8').trim(),
    bytes: {
      installer: size(path.join(out, need[0])),
      portableZip: size(path.join(out, need[1])),
      unpacked: size(portable),
      shell: size(path.join(portable, 'mcp-shell-app.exe')),
      nodeExe: size(path.join(portable, 'server', 'node.exe')),
      tsServer: size(path.join(portable, 'server', 'dist')) + size(path.join(portable, 'server', 'node_modules')),
      rustServer: size(path.join(portable, 'server', 'mcp-terminal-server.exe')),
    },
    electronInside: false,
  };
  fs.writeFileSync(path.join(out, 'delivery.json'), JSON.stringify(report, null, 1) + '\n');
  const mb = (bytes) => (bytes / 1024 / 1024).toFixed(1) + ' MB';
  console.log('\n' + Object.entries(report.bytes).map(([name, bytes]) => `${name}: ${mb(bytes)}`).join('; '));
  // On GitHub Actions the sizes are also said on the page of the run, which needs no sign-in.
  if (process.env.GITHUB_ACTIONS) console.log(`::notice title=delivery::${Object.entries(report.bytes).map(([name, bytes]) => `${name} ${mb(bytes)}`).join('; ')}; no Electron inside`);
}

try {
  if (!process.argv.includes('--check')) build();
  check();
} catch (error) {
  if (process.env.GITHUB_ACTIONS) console.log(`::error title=delivery::${error.message}`);
  console.error(`\npackage: ${error.message}`);
  process.exit(1);
}
