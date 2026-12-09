//! Finding and starting Chrome or Edge as the reference does (SPEC-011 R4b, FR-3, FR-6).
//!
//! A browser started for work runs in a job that ends with the server, with a temporary profile, as
//! `puppeteer.launch` gives it. A browser started by `launch_if_missing` is left running on purpose.
use mcp_terminal_handles::job::{self, Job};
use std::{path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::{Child, Command},
    time::timeout,
};

const CREATE_SUSPENDED: u32 = 0x0000_0004;
const DETACHED_PROCESS: u32 = 0x0000_0008;
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

fn env(name: &str) -> Option<String> {
    crate::settings::var(name).filter(|v| !v.is_empty())
}

/// `getBrowserExecutable`: the settings first, then Chrome and Edge in their usual places.
pub fn executable(edge_first: bool) -> Result<String, String> {
    for name in ["BROWSER_EXECUTABLE_PATH", "PUPPETEER_EXECUTABLE_PATH"] {
        if let Some(path) = env(name)
            && Path::new(&path).exists()
        {
            return Ok(path);
        }
    }
    let local = env("LOCALAPPDATA").unwrap_or_default();
    let files = env("ProgramFiles").unwrap_or_else(|| r"C:\Program Files".to_owned());
    let files86 = env("ProgramFiles(x86)").unwrap_or_else(|| r"C:\Program Files (x86)".to_owned());
    let join = |base: &str, rest: &str| Path::new(base).join(rest).to_string_lossy().into_owned();
    let chrome = [
        join(&files, r"Google\Chrome\Application\chrome.exe"),
        join(&files86, r"Google\Chrome\Application\chrome.exe"),
        join(&local, r"Google\Chrome\Application\chrome.exe"),
    ];
    let edge = [
        join(&files86, r"Microsoft\Edge\Application\msedge.exe"),
        join(&files, r"Microsoft\Edge\Application\msedge.exe"),
        join(&local, r"Microsoft\Edge\Application\msedge.exe"),
    ];
    let (first, second) = if edge_first {
        (edge, chrome)
    } else {
        (chrome, edge)
    };
    first
        .into_iter()
        .chain(second)
        .find(|p| Path::new(p).exists())
        .ok_or_else(|| {
            "No supported browser (Google Chrome or Microsoft Edge) found on the host system. \
             Please ensure Chrome or Edge is installed or specify BROWSER_EXECUTABLE_PATH."
                .to_owned()
        })
}

/// A browser this server started for its own work: it ends with the job, its profile is removed.
pub struct Launched {
    pub child: Child,
    tree: Job,
    profile: std::path::PathBuf,
}

impl Launched {
    pub async fn end(mut self) {
        if timeout(Duration::from_secs(5), self.child.wait())
            .await
            .is_err()
        {
            let _ = self.tree.terminate(1);
            let _ = timeout(Duration::from_secs(2), self.child.wait()).await;
        }
        // The browser lets go of its profile a moment after it exits.
        for _ in 0..10 {
            if std::fs::remove_dir_all(&self.profile).is_ok() || !self.profile.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
}

/// The switches `puppeteer.launch` gives a browser, with those the reference adds.
fn switches(headless: bool, profile: &Path) -> Vec<String> {
    let mut args: Vec<String> = [
        "--allow-pre-commit-input",
        "--disable-background-networking",
        "--disable-background-timer-throttling",
        "--disable-backgrounding-occluded-windows",
        "--disable-breakpad",
        "--disable-client-side-phishing-detection",
        "--disable-component-extensions-with-background-pages",
        "--disable-crash-reporter",
        "--disable-default-apps",
        "--disable-dev-shm-usage",
        "--disable-hang-monitor",
        "--disable-infobars",
        "--disable-ipc-flooding-protection",
        "--disable-popup-blocking",
        "--disable-prompt-on-repost",
        "--disable-renderer-backgrounding",
        "--disable-search-engine-choice-screen",
        "--disable-sync",
        "--enable-automation",
        "--export-tagged-pdf",
        "--force-color-profile=srgb",
        "--metrics-recording-only",
        "--no-first-run",
        "--password-store=basic",
        "--use-mock-keychain",
        "--disable-blink-features=AutomationControlled",
        "--remote-debugging-port=0",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();
    args.push(format!("--user-data-dir={}", profile.display()));
    if headless {
        args.extend(["--headless=new", "--hide-scrollbars", "--mute-audio"].map(str::to_owned));
    } else {
        args.push("--start-maximized".to_owned());
    }
    args.push("about:blank".to_owned());
    args
}

/// Starts a browser for work and returns it with the address of its DevTools socket.
pub async fn launch(executable: &str, headless: bool) -> Result<(Launched, String), String> {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let profile = std::env::temp_dir().join(format!(
        "puppeteer_dev_chrome_profile-{}-{stamp}",
        std::process::id()
    ));
    std::fs::create_dir_all(&profile).map_err(|e| e.to_string())?;
    job::private_std_handles();
    let mut command = Command::new(executable);
    command
        .args(switches(headless, &profile))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(false);
    #[cfg(windows)]
    command.creation_flags(CREATE_SUSPENDED);
    let tree = Job::ending_with_owner().map_err(|e| e.to_string())?;
    let mut child = command.spawn().map_err(|e| e.to_string())?;
    let placed = match child.raw_handle() {
        Some(handle) => tree.assign(handle),
        None => Err(std::io::Error::other("the browser has no process handle")),
    };
    if let Err(error) = placed.and_then(|()| job::resume(child.id().unwrap_or_default())) {
        let _ = child.start_kill();
        return Err(error.to_string());
    }
    let stderr = child.stderr.take();
    let mut launched = Launched {
        child,
        tree,
        profile,
    };
    let found = async {
        let mut lines = BufReader::new(stderr?).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if let Some(at) = line.find("ws://")
                && line.contains("DevTools listening on")
            {
                let address = line[at..].trim().to_owned();
                // Keep reading so the browser never blocks on a full pipe.
                tokio::spawn(async move { while let Ok(Some(_)) = lines.next_line().await {} });
                return Some(address);
            }
        }
        None
    };
    match timeout(Duration::from_secs(30), found).await {
        Ok(Some(address)) => Ok((launched, address)),
        Ok(None) => {
            let code = launched
                .child
                .try_wait()
                .ok()
                .flatten()
                .and_then(|s| s.code());
            let _ = launched.tree.terminate(1);
            launched.end().await;
            Err(format!(
                "Failed to launch the browser process! (exit code {code:?})"
            ))
        }
        Err(_) => {
            let _ = launched.tree.terminate(1);
            launched.end().await;
            Err("Timed out after 30000 ms while waiting for the WS endpoint URL to appear in stdout!".to_owned())
        }
    }
}

/// `launchDebugBrowser`: a browser with a debugging port and a lasting profile that outlives the server.
/// The answer is the profile folder, for the audit record.
pub fn launch_debug(executable: &str, port: &str) -> Result<String, String> {
    let profile = env("BROWSER_DEBUG_PROFILE_DIR").unwrap_or_else(|| {
        let base = env("LOCALAPPDATA")
            .or_else(|| env("USERPROFILE"))
            .unwrap_or_default();
        Path::new(&base)
            .join("terminal-mcp")
            .join("browser-profile")
            .to_string_lossy()
            .into_owned()
    });
    std::fs::create_dir_all(&profile).map_err(|e| e.to_string())?;
    job::private_std_handles();
    let mut command = std::process::Command::new(executable);
    command
        .args([
            format!("--remote-debugging-port={port}"),
            format!("--user-data-dir={profile}"),
            "--no-first-run".to_owned(),
            "--no-default-browser-check".to_owned(),
            "--start-maximized".to_owned(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    // The reference ignores a failed start here; the wait for the port reports it.
    let _ = command.spawn();
    Ok(profile)
}
