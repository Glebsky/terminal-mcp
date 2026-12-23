// SPEC-025 FR-2: Electron does not come back. Looks at tracked names and at the two package manifests only.
const PATHS = [/^desktop\/src\/main\//, /^electron-builder\.yml$/, /^tsconfig\.electron\.json$/];

export function electronFindings(files, read) {
  const found = files.filter((p) => PATHS.some((rx) => rx.test(p))).map((p) => `${p}: a path of Electron`);
  if (files.includes('package.json')) {
    const text = read('package.json');
    if (/"(?:electron|electron-builder)"\s*:/.test(text)) found.push('package.json: the package electron or electron-builder');
    if (/"main"\s*:\s*"dist-desktop/.test(text)) found.push('package.json: main points at the Electron main process');
  }
  if (files.includes('package-lock.json')) {
    if (/"node_modules\/electron(?:-builder)?"/.test(read('package-lock.json'))) found.push('package-lock.json: the package electron or electron-builder');
  }
  return found;
}