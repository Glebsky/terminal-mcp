# Windows packaging and HTTP 504

The delivery is built by the Tauri shell. From the project directory:

```powershell
npm ci
node shell/scripts/package.mjs           # builds an NSIS installer and a portable ZIP into shell/out/
node shell/scripts/package.mjs --check   # only checks an existing shell/out/
```

Needed: Node 24, the Rust toolchain `1.100.1-x86_64-pc-windows-msvc` (rustup) and the locked npm dependencies. The program lies beside a `server\` folder: `node.exe`, the built TS server with its runtime dependencies by `package-lock.json`, and the Rust server. Nothing is signed by this command; signing is a step of the Release workflow ([SPEC-020](docs/spec/SPEC-020-releases.md)). The check inside the script fails the build if anything of Electron lands in the delivery.

## Check what was built

```powershell
node shell/scripts/smoke.mjs --zip auto                    # portable ZIP with the TS server, no Node on PATH
node shell/scripts/smoke.mjs --engine=rust --zip auto      # portable ZIP with the Rust server
node shell/scripts/smoke.mjs --installer auto              # install, run and remove
```

## If a gateway timeout occurs

HTTP 504 is a response from a remote gateway, not a compilation error. Keep the log lines right before the stack trace: they name the requested artifact and the stage. First-time packaging may need official helpers (NSIS, WiX) that Tauri downloads and caches.

Do not clear working caches as the first response, disable TLS or certificate validation, or download replacement binaries from an untrusted mirror. Retry after the service or the network recovers and keep the original error and URL.

## An older release folder

A `release/` folder left by an earlier build is not touched by the commands above. Never delete it as a way to fix a build error: it may hold the portable data of a program that is in use.