//! The job on a real process tree (SPEC-011 R4a, AC9 and AC11): ending it ends a grandchild whose parent
//! has exited, and dropping it ends nothing. Every process here is a harmless `ping` to the loopback.
#![cfg(windows)]

use mcp_terminal_handles::job::{Job, resume};
use std::{
    os::windows::{io::AsRawHandle, process::CommandExt},
    path::PathBuf,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const CREATE_SUSPENDED: u32 = 0x4;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn system(program: &str) -> PathBuf {
    PathBuf::from(std::env::var_os("SystemRoot").expect("SystemRoot"))
        .join("System32")
        .join(program)
}

/// cmd, started suspended and put into `job`, that starts a long `ping` in the background and then
/// either exits at once (`leave`) or waits for it.
fn tree(job: &Job, leave: bool, seconds: u32) -> Child {
    let ping = system("PING.EXE");
    let line = format!(
        "/d /c start \"\" /b \"{}\" -n {seconds} 127.0.0.1 >nul{}",
        ping.display(),
        if leave {
            ""
        } else {
            " & ping -n 60 127.0.0.1 >nul"
        }
    );
    let child = Command::new(system("cmd.exe"))
        .raw_arg(line)
        .creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("cmd starts");
    job.assign(child.as_raw_handle())
        .expect("the process goes into the job");
    resume(child.id()).expect("the process runs");
    child
}

fn until(what: &str, ms: u64, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_millis(ms);
    while !done() {
        assert!(Instant::now() < end, "{what}");
        thread::sleep(Duration::from_millis(25));
    }
}

#[test]
fn ending_the_job_ends_a_process_whose_parent_has_exited() {
    let job = Job::new().expect("a job");
    let mut parent = tree(&job, true, 60);
    parent.wait().expect("cmd exits");
    until("the background ping is in the job", 5000, || {
        job.active().unwrap() >= 1
    });
    job.terminate(1).expect("the job ends");
    until("the job is empty", 5000, || job.active().unwrap() == 0);
}

#[test]
fn ending_the_job_ends_the_whole_live_tree() {
    let job = Job::new().expect("a job");
    let mut parent = tree(&job, false, 60);
    until("cmd and both pings are in the job", 5000, || {
        job.active().unwrap() >= 3
    });
    job.terminate(1).expect("the job ends");
    assert_eq!(parent.wait().expect("cmd ends").code(), Some(1));
    until("the job is empty", 5000, || job.active().unwrap() == 0);
}

#[test]
fn dropping_the_job_leaves_its_processes_running() {
    let job = Job::new().expect("a job");
    // A ping long enough to outlive a cold PowerShell on a runner (an 8 s one had ended before the query
    // ran); the test ends it itself afterwards. It holds nothing and writes nothing.
    let mut parent = tree(&job, true, 60);
    let cmd = parent.id();
    parent.wait().expect("cmd exits");
    until("the background ping is in the job", 5000, || {
        job.active().unwrap() >= 1
    });
    drop(job);
    thread::sleep(Duration::from_millis(500));
    // Other tests run pings at the same time: this one is found by the number of the cmd that started it.
    let query = format!(
        "@(Get-CimInstance Win32_Process -Filter 'ParentProcessId={cmd}' | Where-Object Name -eq 'PING.EXE' | ForEach-Object ProcessId) -join ','"
    );
    let found = Command::new(system(r"WindowsPowerShell\v1.0\powershell.exe"))
        .args(["-NoProfile", "-NonInteractive", "-Command", &query])
        .output()
        .expect("powershell");
    let pids: Vec<String> = String::from_utf8_lossy(&found.stdout)
        .trim()
        .split(',')
        .filter(|pid| !pid.is_empty())
        .map(str::to_owned)
        .collect();
    for pid in &pids {
        let _ = Command::new(system("taskkill.exe"))
            .args(["/PID", pid, "/F"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    assert_eq!(
        pids.len(),
        1,
        "the background ping ended when the job was dropped"
    );
}
