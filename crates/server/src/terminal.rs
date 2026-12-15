//! `terminal_execute` (SPEC-011 R4a): a command in PowerShell or cmd, as the TS reference runs it, with
//! its output, its exit code and what happened to it.
//!
//! The reference is `src/tools/command.ts`. What is the same: the arguments of both shells, the
//! environment without the server's credentials, a limit of MAX_OUTPUT_BYTES on each of the two
//! channels cut at a whole character, the time limit, one second for the rest of the output after the
//! shell exits, two seconds at most after a process tree was ended, and the fields of the answer.
//! What differs, on purpose: the shells are taken by their full path in System32 (O8), and the tree of
//! a command is a Windows job, so the time limit and a cancel end also a process whose parent has
//! already exited, which `taskkill /T` of the reference cannot reach.
use mcp_terminal_core::json::Json;
use mcp_terminal_handles::job::{self, Job};
use std::{
    ffi::OsString,
    io,
    path::PathBuf,
    process::Stdio,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Command,
    task::JoinHandle,
    time::{Instant, sleep_until, timeout_at},
};
use tokio_util::sync::CancellationToken;

/// After the shell exits, how long the rest of its output is waited for (SPEC-005 FR-4.2).
const OUTPUT_DRAIN: Duration = Duration::from_millis(1_000);
/// After a tree was ended, the latest an answer comes (SPEC-005 FR-4.1).
const HARD_STOP: Duration = Duration::from_millis(2_000);
/// The longest time limit a call may ask for, as in the reference.
pub const MOST_TIMEOUT_MS: u64 = 900_000;
/// The variable that carries the command text into the nested cmd.
const CMD_COMMAND_VAR: &str = "MCP_TERMINAL_COMMAND";
/// The exit code a process gets when its tree is ended, the one `taskkill /F` gives.
const ENDED: u32 = 1;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(windows)]
const CREATE_SUSPENDED: u32 = 0x0000_0004;

/// The owner's limits for commands: `COMMAND_TIMEOUT_MS` and `MAX_OUTPUT_BYTES`.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub timeout_ms: u64,
    pub output: u64,
}

/// What became of one command, the fields of the answer of the reference.
#[derive(Debug, Default)]
pub struct Run {
    pub exit_code: Option<u32>,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
    pub truncated: bool,
    pub background_left: bool,
    pub aborted: bool,
}

impl Run {
    /// The answer as the reference prints it.
    pub fn json(&self) -> Json {
        Json::Map(vec![
            (
                "exitCode",
                self.exit_code
                    .map_or(Json::Null, |code| Json::Num(u64::from(code))),
            ),
            ("stdout", Json::Str(self.stdout.clone())),
            ("stderr", Json::Str(self.stderr.clone())),
            ("timedOut", Json::Bool(self.timed_out)),
            ("truncated", Json::Bool(self.truncated)),
            ("backgroundLeft", Json::Bool(self.background_left)),
            ("aborted", Json::Bool(self.aborted)),
        ])
    }
    /// An error result, as `exitCode !== 0 || timedOut` of the reference.
    pub fn failed(&self) -> bool {
        self.exit_code != Some(0) || self.timed_out
    }
}

/// The server's credentials, which never reach a command (`SENSITIVE_ENV_NAME` of the reference).
fn sensitive(name: &str) -> bool {
    const NAMES: [&str; 9] = [
        "MCP_API_KEY",
        "BASIC_AUTH_PASSWORD",
        "NGROK_AUTHTOKEN",
        "NGROK_TOKEN",
        "NGROK_API_KEY",
        "TUNA_API_KEY",
        "CLOUDFLARE_TUNNEL_TOKEN",
        "TUNNEL_TOKEN",
        "DOTENV_PATH",
    ];
    NAMES.iter().any(|known| known.eq_ignore_ascii_case(name))
}

/// A program of Windows by its full path, never one found in the working folder or on PATH.
fn system(name: &str) -> PathBuf {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| OsString::from(r"C:\Windows"));
    PathBuf::from(root).join("System32").join(name)
}

/// Bytes of one channel, at most `most` of them.
#[derive(Default)]
struct Capped {
    bytes: Vec<u8>,
    truncated: bool,
}

fn read_capped<R: AsyncRead + Unpin + Send + 'static>(
    mut from: R,
    most: u64,
    into: Arc<Mutex<Capped>>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut chunk = vec![0u8; 64 * 1024];
        loop {
            match from.read(&mut chunk).await {
                Ok(0) | Err(_) => return,
                Ok(read) => {
                    let mut held = into.lock().unwrap_or_else(PoisonError::into_inner);
                    let room = usize::try_from(most)
                        .unwrap_or(usize::MAX)
                        .saturating_sub(held.bytes.len());
                    if read > room {
                        held.truncated = true;
                    }
                    let taken = read.min(room);
                    held.bytes.extend_from_slice(&chunk[..taken]);
                }
            }
        }
    })
}

/// A channel that reached the limit may end inside a character: that part is dropped (SPEC-006 FR-2).
fn decode(bytes: &[u8], most: u64) -> String {
    let mut end = bytes.len();
    if end as u64 >= most {
        let mut start = end;
        while start > 0 && end - start < 4 && bytes[start - 1] & 0xc0 == 0x80 {
            start -= 1;
        }
        if start > 0 {
            let lead = bytes[start - 1];
            let wanted = mcp_terminal_core::text::sequence_len(lead);
            if wanted > 1 && end - (start - 1) < wanted {
                end = start - 1;
            }
        }
    }
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

/// The program and how it is started for `command` in the chosen shell.
fn shell_command(command: &str, cmd: bool) -> Command {
    let mut child;
    if cmd {
        // As in the reference: the command travels in a variable that delayed expansion substitutes after
        // the outer cmd parsed its own line, so quotes and operators reach the inner cmd untouched.
        // The two programs are not quoted: a line after /c that starts with a quote and holds more
        // than two loses its first and last quote. System32 has no space in its path.
        let inner = system("cmd.exe");
        let chcp = system("chcp.com");
        child = Command::new(system("cmd.exe"));
        child.raw_arg(format!(
            "/d /v:on /c {} 65001 >nul & {} /d /s /c \"!{CMD_COMMAND_VAR}!\"",
            chcp.display(),
            inner.display()
        ));
    } else {
        child = Command::new(system(r"WindowsPowerShell\v1.0\powershell.exe"));
        child.args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            &format!(
                "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; $OutputEncoding = [System.Text.Encoding]::UTF8; {command}"
            ),
        ]);
    }
    child
}

/// Starts `command` in `cwd` inside `tree`: suspended until it is in the job, so nothing it
/// starts can be outside it, with both output channels piped (SPEC-016: also the background jobs).
pub fn start(command: &str, cmd: bool, cwd: &str, tree: &Job) -> io::Result<tokio::process::Child> {
    // The server's own pipes to its parent stay out of the command and of what it leaves running.
    job::private_std_handles();
    let mut child = shell_command(command, cmd);
    child.env_clear();
    for (name, value) in std::env::vars_os() {
        if !sensitive(&name.to_string_lossy()) {
            child.env(name, value);
        }
    }
    // The reference puts the values of its environment file into its own environment.
    for (name, value) in crate::settings::file_only() {
        if !sensitive(&name) {
            child.env(name, value);
        }
    }
    child
        .env("PYTHONIOENCODING", "utf-8")
        .env("LANG", "en_US.UTF-8")
        .env("LC_ALL", "en_US.UTF-8");
    if cmd {
        child.env(CMD_COMMAND_VAR, command);
    }
    child
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(false);
    #[cfg(windows)]
    child.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);

    let mut child = child.spawn()?;
    // The process is suspended until it is in the job, so nothing it starts can be outside it.
    let placed = match child.raw_handle() {
        Some(handle) => tree.assign(handle),
        None => Err(io::Error::other("the shell has no process handle")),
    };
    let resumed = placed.and_then(|()| match child.id() {
        Some(pid) => job::resume(pid),
        None => Err(io::Error::other("the shell has no process number")),
    });
    if let Err(error) = resumed {
        let _ = child.start_kill();
        return Err(error);
    }
    Ok(child)
}

/// Ends the tree of a call whose future is dropped before it decided what became of the command.
struct EndOnDrop<'a> {
    tree: &'a Job,
    armed: bool,
}

impl Drop for EndOnDrop<'_> {
    fn drop(&mut self) {
        if self.armed {
            let _ = self.tree.terminate(ENDED);
        }
    }
}

/// Runs `command` in `cwd` and says what became of it. `cancel` is the cancel of this call.
pub async fn run(
    command: &str,
    cmd: bool,
    cwd: &str,
    timeout_ms: u64,
    limits: Limits,
    cancel: &CancellationToken,
) -> io::Result<Run> {
    if cancel.is_cancelled() {
        return Ok(Run {
            aborted: true,
            ..Run::default()
        });
    }
    let tree = Job::new()?;
    let mut child = start(command, cmd, cwd, &tree)?;
    // A cancelled call may be dropped rather than told (rmcp ends its task): the tree goes with it.
    let mut guard = EndOnDrop {
        tree: &tree,
        armed: true,
    };

    let (out, err) = (
        Arc::new(Mutex::new(Capped::default())),
        Arc::new(Mutex::new(Capped::default())),
    );
    let mut readers = Vec::new();
    if let Some(stdout) = child.stdout.take() {
        readers.push(read_capped(stdout, limits.output, out.clone()));
    }
    if let Some(stderr) = child.stderr.take() {
        readers.push(read_capped(stderr, limits.output, err.clone()));
    }
    let stops: Vec<_> = readers.iter().map(JoinHandle::abort_handle).collect();
    let closed = async move {
        for reader in readers {
            let _ = reader.await;
        }
    };
    tokio::pin!(closed);

    let mut run = Run::default();
    let limit = Instant::now() + Duration::from_millis(timeout_ms.min(MOST_TIMEOUT_MS));
    let held: bool;
    tokio::select! {
        status = child.wait() => {
            run.exit_code = status.ok().and_then(|status| status.code()).map(|code| code as u32);
            // `close` of the reference waits for every copy of the pipes; a process started with
            // `start /b` keeps them open, so the rest of the output gets a moment and no more.
            let drain = Instant::now() + OUTPUT_DRAIN;
            held = tokio::select! {
                done = timeout_at(drain, &mut closed) => done.is_err(),
                () = cancel.cancelled() => {
                    run.aborted = true;
                    let _ = tree.terminate(ENDED);
                    timeout_at(drain, &mut closed).await.is_err()
                }
            };
        }
        () = sleep_until(limit) => {
            run.timed_out = true;
            held = end(&tree, &mut child, &mut closed, &mut run).await;
        }
        () = cancel.cancelled() => {
            run.aborted = true;
            held = end(&tree, &mut child, &mut closed, &mut run).await;
        }
    }
    guard.armed = false;
    run.background_left = held;
    if held {
        // The pipes are let go; the process that holds them goes on, as in the reference.
        for stop in &stops {
            stop.abort();
        }
    }
    let take = |channel: &Arc<Mutex<Capped>>| {
        let held = channel.lock().unwrap_or_else(PoisonError::into_inner);
        (decode(&held.bytes, limits.output), held.truncated)
    };
    let (stdout, cut_out) = take(&out);
    let (stderr, cut_err) = take(&err);
    run.stdout = stdout;
    run.stderr = stderr;
    run.truncated = cut_out || cut_err;
    Ok(run)
}

/// Ends the whole tree and waits at most `HARD_STOP` for the shell and its pipes. Whether the pipes
/// were still held when the wait ended.
async fn end(
    tree: &Job,
    child: &mut tokio::process::Child,
    closed: &mut std::pin::Pin<&mut impl std::future::Future<Output = ()>>,
    run: &mut Run,
) -> bool {
    let _ = tree.terminate(ENDED);
    let stop = Instant::now() + HARD_STOP;
    if let Ok(Ok(status)) = timeout_at(stop, child.wait()).await {
        run.exit_code = status.code().map(|code| code as u32);
    }
    timeout_at(stop, closed.as_mut()).await.is_err()
}

/// The folder a bare `cd <dir>` command names (`CD_COMMAND` of the reference), or `None`.
pub fn cd_target(command: &str) -> Option<&str> {
    use mcp_terminal_core::text::js_space;
    let rest = command.trim_start_matches(js_space);
    let word_end = rest.find(js_space)?;
    let word = &rest[..word_end];
    if !["cd", "chdir", "set-location", "sl"]
        .iter()
        .any(|known| known.eq_ignore_ascii_case(word))
    {
        return None;
    }
    let mut dir = rest[word_end..]
        .trim_start_matches(js_space)
        .trim_end_matches(js_space);
    dir = dir.strip_prefix(['\'', '"']).unwrap_or(dir);
    dir = dir.strip_suffix(['\'', '"']).unwrap_or(dir);
    if dir.is_empty() || dir.contains(['\'', '"', ';', '\n', '\r', '&', '|']) {
        return None;
    }
    Some(dir.trim_matches(js_space))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cut_channel_loses_only_the_character_it_ends_in() {
        let text = "Aé🙂Б".as_bytes();
        assert_eq!(decode(&text[..5], 5), "Aé");
        assert_eq!(decode(&text[..3], 3), "Aé");
        assert_eq!(decode(&text[..7], 7), "Aé🙂");
        // Under the limit nothing is dropped, not even a broken end.
        assert_eq!(decode(&text[..5], 100), "Aé\u{fffd}");
    }

    #[test]
    fn a_bare_cd_names_its_folder_and_anything_else_does_not() {
        assert_eq!(cd_target("cd sub"), Some("sub"));
        assert_eq!(cd_target("  Set-Location 'my dir'  "), Some("my dir"));
        assert_eq!(cd_target("SL \"x\""), Some("x"));
        assert_eq!(cd_target("chdir .."), Some(".."));
        assert_eq!(cd_target("cd sub & dir"), None);
        assert_eq!(cd_target("cd sub; ls"), None);
        assert_eq!(cd_target("cd"), None);
        assert_eq!(cd_target("cdx sub"), None);
        assert_eq!(cd_target("echo cd sub"), None);
    }

    #[test]
    fn the_credentials_of_the_server_are_known_in_any_case() {
        assert!(sensitive("mcp_api_key"));
        assert!(sensitive("DOTENV_PATH"));
        assert!(!sensitive("NGROK_REGION"));
        assert!(!sensitive("PATH"));
    }
}
