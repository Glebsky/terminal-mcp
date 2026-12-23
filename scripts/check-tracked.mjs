import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { electronFindings } from './electron-guard.mjs';
// Examine names only, never read the contents of an unwanted tracked credential.
const tracked = execFileSync('git',['ls-files','--cached','-z'],{encoding:'utf8'}).split('\0').filter(Boolean);
const forbidden = tracked.filter(p => /(?:^|\/)\.env(?:$|\.)/i.test(p) && !/(?:^|\/)\.env\.example$/i.test(p)
  || /\.bak$/i.test(p) || /^(?:dist[^/]*|release)\//i.test(p));
if (forbidden.length) { console.error('Remove these local/generated paths from the index:',forbidden.join(', ')); process.exitCode=1; }
else console.log('Index contains no forbidden env, backup, release or build artifacts.');
const electron = electronFindings(tracked, (name) => readFileSync(name, 'utf8'));
if (electron.length) { console.error('Electron is back (SPEC-025):', electron.join('; ')); process.exitCode = 1; }
