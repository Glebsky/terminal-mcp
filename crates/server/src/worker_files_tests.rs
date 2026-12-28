//! SPEC-022 FR-7, AC6: what a worker may do with files, on a throwaway folder.
use super::*;
use mcp_terminal_core::Workspace;
use std::path::PathBuf;

struct Stand {
    base: String,
    folder: String,
    files: Arc<Files>,
}

impl Stand {
    fn new(name: &str) -> Self {
        let base = std::env::temp_dir().join(format!("mcp-wf-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        for dir in ["proj/sub", "outside", "home", "hist"] {
            fs::create_dir_all(base.join(dir)).unwrap();
        }
        let base = real(base.to_str().unwrap()).unwrap();
        let history = history::History::open(PathBuf::from(paths::join(&base, "hist"))).unwrap();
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
            base,
            files: Arc::new(files),
        }
    }
    fn at(&self, rest: &str) -> String {
        paths::join(&self.base, &rest.replace('/', "\\"))
    }
    fn put(&self, rest: &str, text: &str) {
        fs::write(self.at(rest), text).unwrap();
    }
    fn text(&self, rest: &str) -> String {
        fs::read_to_string(self.at(rest)).unwrap_or_default()
    }
    fn worker(&self, access: Access, booked: bool) -> WorkerFiles {
        WorkerFiles::new(
            self.files.clone(),
            &self.folder,
            access,
            1,
            7,
            Box::new(move |_| booked),
        )
    }
}

fn names(tools: &[Value]) -> Vec<String> {
    tools
        .iter()
        .map(|t| t["function"]["name"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn it_reads_and_lists_only_inside_its_folder() {
    let s = Stand::new("read");
    s.put("proj/a.txt", "inside words");
    s.put("outside/secret.txt", "SECRET-OUTSIDE");
    let w = s.worker(Access::Read, false);
    let seen = w.call(READ, &json!({ "path": "a.txt" })).unwrap();
    assert!(seen.contains("inside words"), "{seen}");
    let listed = w.call(LIST, &json!({ "path": "." })).unwrap();
    assert!(listed.contains("a.txt"), "{listed}");
    let absolute = s.at("outside/secret.txt");
    for bad in [
        "..\\outside\\secret.txt",
        "sub\\..\\..\\outside\\secret.txt",
        absolute.as_str(),
    ] {
        let refused = w.call(READ, &json!({ "path": bad })).unwrap_err();
        assert!(refused.starts_with("OUTSIDE_FOLDER"), "{bad}: {refused}");
        assert!(!refused.contains("SECRET-OUTSIDE"));
    }
    let listing = w.call(LIST, &json!({ "path": ".." })).unwrap_err();
    assert!(listing.starts_with("OUTSIDE_FOLDER"), "{listing}");
}

#[cfg(windows)]
#[test]
fn a_link_inside_the_folder_that_leads_out_is_refused() {
    let s = Stand::new("link");
    s.put("outside/secret.txt", "SECRET-OUTSIDE");
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J", &s.at("proj/link"), &s.at("outside")])
        .output()
        .unwrap();
    assert!(made.status.success(), "a junction is made");
    let w = s.worker(Access::Write, false);
    let read = w
        .call(READ, &json!({ "path": "link\\secret.txt" }))
        .unwrap_err();
    assert!(read.starts_with("OUTSIDE_FOLDER"), "{read}");
    let wrote = w
        .call(WRITE, &json!({ "path": "link\\new.txt", "content": "x" }))
        .unwrap_err();
    assert!(wrote.starts_with("OUTSIDE_FOLDER"), "{wrote}");
    assert!(!std::path::Path::new(&s.at("outside/new.txt")).exists());
}

#[test]
fn the_level_read_has_no_tool_to_write_and_refuses_the_call() {
    let s = Stand::new("level");
    s.put("proj/a.txt", "before");
    let read = s.worker(Access::Read, false);
    assert_eq!(names(&read.tools()), [READ, LIST]);
    let refused = read
        .call(WRITE, &json!({ "path": "a.txt", "content": "after" }))
        .unwrap_err();
    assert!(refused.starts_with("READ_ONLY"), "{refused}");
    assert_eq!(s.text("proj/a.txt"), "before");
    assert_eq!(
        names(&s.worker(Access::Write, false).tools()),
        [READ, LIST, WRITE]
    );
}

#[test]
fn a_write_is_in_the_history_under_the_worker_and_goes_back_in_one_call() {
    let s = Stand::new("history");
    s.put("proj/a.txt", "before");
    let w = s.worker(Access::Write, false);
    assert_eq!(w.label(), "worker:1:7");
    w.call(WRITE, &json!({ "path": "a.txt", "content": "after" }))
        .unwrap();
    w.call(WRITE, &json!({ "path": "sub\\b.txt", "content": "new" }))
        .unwrap();
    assert_eq!(s.text("proj/a.txt"), "after");
    let listed = s
        .files
        .history_command(&json!({ "type": "history:list", "session": "worker:1:7" }));
    assert_eq!(listed["ok"], true, "{listed}");
    assert!(
        listed.to_string().matches("worker:1:7").count() >= 2,
        "{listed}"
    );
    let other = s
        .files
        .history_command(&json!({ "type": "history:list", "session": "worker:1:8" }));
    assert!(!other.to_string().contains("worker:1:7"), "{other}");
    let back = s
        .files
        .history_command(&json!({ "type": "history:rollback_session", "session": "worker:1:7" }));
    assert_eq!(back["ok"], true, "{back}");
    assert_eq!(s.text("proj/a.txt"), "before");
}

#[test]
fn a_booked_path_a_path_outside_and_every_other_tool_change_nothing() {
    let s = Stand::new("refuse");
    s.put("proj/a.txt", "before");
    let booked = s.worker(Access::Full, true);
    let leased = booked
        .call(WRITE, &json!({ "path": "a.txt", "content": "after" }))
        .unwrap_err();
    assert!(leased.starts_with("FILE_LEASED"), "{leased}");
    assert_eq!(s.text("proj/a.txt"), "before");
    let w = s.worker(Access::Full, false);
    let outside = w
        .call(
            WRITE,
            &json!({ "path": "..\\outside\\x.txt", "content": "x" }),
        )
        .unwrap_err();
    assert!(outside.starts_with("OUTSIDE_FOLDER"), "{outside}");
    assert!(!std::path::Path::new(&s.at("outside/x.txt")).exists());
    for other in [
        "file_delete",
        "file_move",
        "terminal_execute",
        "delete_file",
    ] {
        let refused = w.call(other, &json!({ "path": "a.txt" })).unwrap_err();
        assert!(refused.starts_with("UNKNOWN_TOOL"), "{other}: {refused}");
    }
    assert_eq!(s.text("proj/a.txt"), "before");
    let nopath = w.call(READ, &json!({})).unwrap_err(); // empty path
    assert!(nopath.starts_with("INVALID"), "{nopath}");
    let none = w.call(WRITE, &json!({ "path": "a.txt" })).unwrap_err();
    assert!(none.starts_with("INVALID"), "{none}");
}
