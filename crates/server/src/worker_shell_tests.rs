//! SPEC-022 AC7 (FR-8, FR-18): the shell of a worker on a throwaway folder, with the real PowerShell.
use super::*;
use crate::files::history::History;
use mcp_terminal_core::{Workspace, paths};
use std::sync::Mutex;
use std::{fs, path::PathBuf, time::Duration, time::Instant};

type Frames = Arc<Mutex<Vec<Value>>>;

struct Stand {
    folder: String,
    files: Arc<Files>,
    frames: Frames,
}

impl Stand {
    fn new(name: &str) -> Self {
        let base = std::env::temp_dir().join(format!("mcp-sh-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        for dir in ["proj", "home", "hist"] {
            fs::create_dir_all(base.join(dir)).unwrap();
        }
        let base = crate::worker_files::real(base.to_str().unwrap()).unwrap();
        let history = History::open(PathBuf::from(paths::join(&base, "hist"))).unwrap();
        let files = Files::new(
            Workspace::new(&base, "", &[]),
            paths::join(&base, "home"),
            "",
            "",
            "",
            1 << 20,
        )
        .with_history(history);
        Self {
            folder: paths::join(&base, "proj"),
            files: Arc::new(files),
            frames: Arc::default(),
        }
    }
    /// Approvals that have a shell to ask: the cards are kept in `frames`.
    fn approvals(&self) -> Approvals {
        let frames = self.frames.clone();
        Approvals::new(true, true, CancellationToken::new())
            .with_emit(move |frame| frames.lock().unwrap().push(frame))
    }
    fn shell(&self, level: Access, approvals: Approvals, list: &[&str]) -> Option<WorkerShell> {
        WorkerShell::new(
            self.files.clone(),
            approvals,
            &self.folder,
            level,
            list.iter().map(|c| (*c).to_owned()).collect(),
            "worker:1:7",
            terminal::Limits {
                timeout_ms: 30_000,
                output: 65_536,
            },
        )
    }
    fn put(&self, name: &str, text: &str) {
        fs::write(paths::join(&self.folder, name), text).unwrap();
    }
    fn there(&self, name: &str) -> bool {
        fs::metadata(paths::join(&self.folder, name)).is_ok()
    }
    /// The cards asked so far.
    fn cards(&self) -> Vec<Value> {
        let frames = self.frames.lock().unwrap();
        frames
            .iter()
            .filter(|f| f["type"] == "approval:request")
            .cloned()
            .collect()
    }
    /// The owner answers the next card.
    async fn answer(&self, approvals: &Approvals, allow: bool) -> Value {
        for _ in 0..250 {
            if let Some(card) = self.cards().last().cloned() {
                approvals.respond(card["id"].as_str().unwrap(), allow);
                return card;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("no card came");
    }
}

fn args(command: &str) -> Value {
    json!({ "command": command })
}

#[tokio::test]
async fn a_listed_command_runs_in_the_folder_of_the_worker_without_a_card() {
    let stand = Stand::new("listed");
    let shell = stand
        .shell(Access::Full, stand.approvals(), &["Get-Location"])
        .unwrap();
    let out = shell
        .run(&args("Get-Location"), &CancellationToken::new())
        .await
        .expect("it runs");
    assert!(
        out.to_lowercase()
            .contains(&stand.folder.to_lowercase().replace('\\', "\\\\"))
            || out.to_lowercase().contains(&stand.folder.to_lowercase()),
        "{out}"
    );
    assert!(stand.cards().is_empty(), "no card for a listed command");
}

#[tokio::test]
async fn a_chain_a_redirection_and_a_substitution_are_refused_and_nothing_runs() {
    let stand = Stand::new("chain");
    stand.put("x", "keep me");
    let shell = stand
        .shell(Access::Full, stand.approvals(), &["Get-Location"])
        .unwrap();
    for command in [
        "Get-Location; Remove-Item x",
        "Get-Location && Remove-Item x",
        "Get-Location | Out-Null",
        "Get-Location > out.txt",
        "Get-Location $(Remove-Item x)",
        "Remove-Item x && Get-Location",
    ] {
        let refused = shell
            .run(&args(command), &CancellationToken::new())
            .await
            .unwrap_err();
        assert!(refused.starts_with("CHAIN"), "{command}: {refused}");
    }
    assert!(stand.there("x"));
    assert!(!stand.there("out.txt"));
    assert!(stand.cards().is_empty(), "a chain does not even get a card");
}

#[tokio::test]
async fn a_command_off_the_list_waits_for_the_owner_and_only_a_yes_runs_it() {
    let stand = Stand::new("card");
    let approvals = stand.approvals();
    let shell = stand
        .shell(Access::Full, approvals.clone(), &["Get-Location"])
        .unwrap();
    let cancel = CancellationToken::new();
    let allowed = args("New-Item allowed.txt -ItemType File");
    let (run, card) = tokio::join!(shell.run(&allowed, &cancel), stand.answer(&approvals, true));
    run.expect("the owner said yes");
    assert!(stand.there("allowed.txt"));
    assert_eq!(card["tool"], "terminal_execute");
    assert_ne!(card["risk"], "none", "{card}");
    assert!(card["summary"].as_str().unwrap().contains("New-Item"));
    let seen = stand.cards().len();
    let refused = args("New-Item refused.txt -ItemType File");
    let (run, _) = tokio::join!(shell.run(&refused, &cancel), async {
        while stand.cards().len() == seen {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        approvals.respond(stand.cards().last().unwrap()["id"].as_str().unwrap(), false);
    });
    let refused = run.unwrap_err();
    assert!(refused.starts_with("DENIED"), "{refused}");
    assert!(!stand.there("refused.txt"));
}

#[tokio::test]
async fn without_the_level_full_there_is_no_shell_and_with_nobody_to_ask_nothing_off_the_list_runs()
{
    let stand = Stand::new("levels");
    for level in [Access::Read, Access::Write] {
        assert!(
            stand
                .shell(level, stand.approvals(), &["Get-Location"])
                .is_none()
        );
    }
    // Approvals are off: a command off the list is not run, and it is not a yes either.
    let shell = stand
        .shell(Access::Full, Approvals::off(), &["Get-Location"])
        .unwrap();
    let refused = shell
        .run(
            &args("New-Item nobody.txt -ItemType File"),
            &CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert!(refused.starts_with("NEEDS_APPROVAL"), "{refused}");
    assert!(!stand.there("nobody.txt"));
    // A listed command still runs.
    assert!(
        shell
            .run(&args("Get-Location"), &CancellationToken::new())
            .await
            .is_ok()
    );
    // And a command that is not text is no command.
    let none = shell
        .run(&json!({}), &CancellationToken::new())
        .await
        .unwrap_err();
    assert!(none.starts_with("INVALID"), "{none}");
}

#[tokio::test]
async fn a_stop_ends_a_running_command_at_once() {
    let stand = Stand::new("stop");
    let shell = stand
        .shell(Access::Full, stand.approvals(), &["Start-Sleep"])
        .unwrap();
    let cancel = CancellationToken::new();
    let later = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(400)).await;
        later.cancel();
    });
    let since = Instant::now();
    let _ = shell.run(&args("Start-Sleep 25"), &cancel).await;
    assert!(
        since.elapsed() < Duration::from_secs(10),
        "{:?}",
        since.elapsed()
    );
}
