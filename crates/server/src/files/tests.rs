//! The file tools on a stand where a folder is swapped for a link after its path was judged, and the
//! small parts by themselves.
#![cfg_attr(not(windows), allow(unused_imports))]
use super::{
    Files,
    error::{Refusal, absent, failure},
    held::{plain, verbatim},
    read::chunk,
    search::Hunt,
    stat::stamp,
};
use mcp_terminal_core::{
    FILE_DELETE, FILE_MKDIR, FILE_MOVE, FILE_READ, FILE_REPLACE, FILE_WRITE, SET_CWD, Workspace,
    json::Json, paths, search::Query,
};
use std::{
    fs, io,
    path::PathBuf,
    time::{Duration, UNIX_EPOCH},
};

#[cfg(windows)]
const INSIDE: &str = "inside words\n";
#[cfg(windows)]
const SENTINEL: &str = "OUTSIDE-SENTINEL words";
/// The size of every file outside: no file inside has it.
#[cfg(windows)]
const OTHER: usize = 4321;

/// A root with a folder that is swapped for a junction to a folder outside of the root: what somebody
/// who can change the tree is able to do between the moment a path is judged and the moment it is used.
#[cfg(windows)]
struct Swapped {
    base: String,
    root: String,
    files: Files,
}
#[cfg(windows)]
impl Swapped {
    fn new(name: &str) -> Self {
        let base = std::env::temp_dir().join(format!("mcp-swap-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        for dir in ["root/flip/deep", "outside/deep", "home"] {
            fs::create_dir_all(base.join(dir)).unwrap();
        }
        let base = plain(fs::canonicalize(&base).unwrap()).unwrap();
        let root = paths::join(&base, "root");
        let home = paths::join(&base, "home");
        let files = Files::new(Workspace::new(&root, "", &[]), home, "", "", "", 1 << 20);
        let made = Self { base, root, files };
        let other = format!("{SENTINEL}{}", " ".repeat(OTHER - SENTINEL.len()));
        for (file, words) in [
            ("root/flip/inside.txt", INSIDE),
            ("root/flip/deep/inside.txt", INSIDE),
            ("outside/inside.txt", other.as_str()),
            ("outside/deep/inside.txt", other.as_str()),
            ("outside/only-outside.txt", other.as_str()),
        ] {
            fs::write(made.at(file), words).unwrap();
        }
        made
    }
    fn at(&self, rest: &str) -> String {
        paths::join(&self.base, &rest.replace('/', "\\"))
    }
    /// The folder `root\flip` goes aside and its name becomes a junction to `outside`.
    fn swap(&self) {
        fs::rename(self.at("root/flip"), self.at("root/kept")).unwrap();
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .args([self.at("root/flip"), self.at("outside")])
            .output()
            .unwrap();
        assert!(made.status.success(), "mklink: {made:?}");
        // The stand is real: by name, what is read now are the words outside.
        let by_name = fs::read_to_string(self.at("root/flip/inside.txt")).unwrap();
        assert!(by_name.starts_with(SENTINEL));
    }
    /// An answer as text, after a look that nothing in it comes from outside the root.
    fn told(&self, said: Result<Json, Refusal>) -> Result<String, Refusal> {
        let said = said.map(|json| json.pretty(&|text| text.to_owned()));
        let text = match &said {
            Ok(text) => text.clone(),
            Err(refusal) => refusal.to_string(),
        };
        let outside = self.at("outside");
        let escaped = outside.replace('\\', "\\\\");
        for mark in [
            SENTINEL,
            "only-outside",
            "\"size\": 4321",
            "(4321 >",
            outside.as_str(),
            escaped.as_str(),
        ] {
            assert!(!text.contains(mark), "{mark} is in the answer: {text}");
        }
        said
    }
    fn hunt(&self, query: Option<&str>) -> Hunt<'_> {
        Hunt {
            files: &self.files,
            query: query.map(|query| Query::new(query, false).unwrap()),
            glob: None,
            most: 100,
            results: Vec::new(),
            truncated: false,
            skipped: Vec::new(),
            skipped_total: 0,
        }
    }
}
#[cfg(windows)]
impl Drop for Swapped {
    fn drop(&mut self) {
        // The junction is removed by itself, never through it: what is outside stays.
        let _ = fs::remove_dir(self.at("root/flip"));
        let kept = fs::read_to_string(self.at("outside/only-outside.txt"))
            .is_ok_and(|text| text.starts_with(SENTINEL));
        let _ = fs::remove_dir_all(&self.base);
        if !std::thread::panicking() {
            assert!(kept, "the folder outside lost its content");
        }
    }
}

#[cfg(windows)]
#[test]
fn a_file_swapped_after_it_was_judged_is_not_read() {
    let s = Swapped::new("read");
    let asked = "flip/inside.txt";
    let (target, _) = s.files.locate(asked, &s.root, Some(FILE_READ)).unwrap();
    let read = |base64| s.told(s.files.read_at(asked, &target, base64, 0, None));
    assert!(read(false).unwrap().contains("inside words"));
    s.swap();
    assert_eq!(read(false), Err(s.files.outside(asked)));
    assert_eq!(read(true), Err(s.files.outside(asked)));
}
#[cfg(windows)]
#[test]
fn a_path_swapped_after_it_was_judged_is_not_described() {
    let s = Swapped::new("stat");
    let asked = ["flip/inside.txt", "flip/deep", "flip"];
    let judged = asked.map(|asked| s.files.locate(asked, &s.root, None).unwrap().0);
    let stat = |i: usize| s.told(s.files.stat_at(asked[i], &judged[i]));
    assert!(stat(0).unwrap().contains("\"size\": 13"));
    assert!(stat(1).unwrap().contains("\"type\": \"directory\""));
    assert!(stat(2).unwrap().contains("\"type\": \"directory\""));
    s.swap();
    // The last one is a link inside the root now: what it leads to is outside and is not described.
    for (i, asked) in asked.iter().enumerate() {
        assert_eq!(stat(i), Err(s.files.outside(asked)), "{}", asked);
    }
}
#[cfg(windows)]
#[test]
fn a_folder_swapped_after_it_was_judged_is_not_listed() {
    let s = Swapped::new("list");
    let asked = ["flip", "flip/deep"];
    let judged = asked.map(|asked| s.files.locate(asked, &s.root, None).unwrap().0);
    let list = |i: usize| s.told(s.files.list_at(asked[i], judged[i].clone(), true, 100, 0));
    let before = list(0).unwrap();
    assert!(
        before.contains("inside.txt") && before.contains("\"size\": 13"),
        "{before}"
    );
    assert!(list(1).unwrap().contains("inside.txt"));
    s.swap();
    for (i, asked) in asked.iter().enumerate() {
        assert_eq!(list(i), Err(s.files.outside(asked)), "{}", asked);
    }
}
#[cfg(windows)]
#[test]
fn a_folder_swapped_after_it_was_judged_is_not_a_working_folder() {
    let s = Swapped::new("cwd");
    let asked = ["flip", "flip/deep"];
    let judged = asked.map(|asked| s.files.locate(asked, &s.root, Some(SET_CWD)).unwrap().0);
    let set = |i: usize| s.files.set_cwd_at(asked[i], judged[i].clone());
    assert_eq!(set(0), Ok(judged[0].clone()));
    assert_eq!(set(1), Ok(judged[1].clone()));
    s.swap();
    for (i, asked) in asked.iter().enumerate() {
        assert_eq!(set(i), Err(s.files.outside(asked)), "{}", asked);
    }
}
#[cfg(windows)]
#[test]
fn a_folder_swapped_during_a_search_is_passed_over() {
    let s = Swapped::new("search");
    let (root, real) = s.files.locate("flip", &s.root, None).unwrap();
    let search = |query: Option<&str>| {
        s.told(
            s.files
                .search_at("flip", root.clone(), &real, None, query, false, 100),
        )
    };
    let before = search(Some("words")).unwrap();
    assert_eq!(before.matches("inside words").count(), 2, "{before}");
    assert_eq!(search(None).unwrap().matches("inside.txt").count(), 2);
    s.swap();
    // The folder that was asked for is elsewhere now: the call is refused.
    assert_eq!(search(Some("words")), Err(s.files.outside("flip")));
    assert_eq!(search(None), Err(s.files.outside("flip")));
    // Deeper, in a walk that has begun: a folder that is a link now is passed over as a link is. A
    // folder or a file below it is not where the walk expects it, and is reported as not found.
    for query in [Some("words"), None] {
        let mut hunt = s.hunt(query);
        hunt.visit(&root);
        assert_eq!((hunt.results.len(), hunt.skipped_total), (0, 0));
        hunt.visit(&paths::join(&root, "deep"));
        hunt.read(&paths::join(&root, "inside.txt")).unwrap();
        assert!(hunt.results.is_empty());
        let skipped = s.told(Ok(Json::List(hunt.skipped))).unwrap();
        let gone = |reason: &str| skipped.matches(reason).count();
        assert_eq!(gone("\"unreadable directory (ENOENT)\""), 1, "{skipped}");
        assert_eq!(gone("\"unreadable (ENOENT)\""), 1, "{skipped}");
    }
}

#[test]
fn paths_reach_windows_literally_and_come_back_plain() {
    for (path, expected) in [
        (r"C:\root\NUL", r"\\?\C:\root\NUL"),
        (r"c:\", r"\\?\c:\"),
        (r"\\server\share\x", r"\\?\UNC\server\share\x"),
        (r"\\?\C:\x", r"\\?\C:\x"),
        (r"\\.\NUL", r"\\.\NUL"),
        (r"relative\x", r"relative\x"),
    ] {
        assert_eq!(verbatim(path), PathBuf::from(expected), "{path}");
    }
    for (path, expected) in [
        (r"\\?\C:\root\a.txt", r"C:\root\a.txt"),
        (r"\\?\UNC\server\share\x", r"\\server\share\x"),
        (r"C:\root", r"C:\root"),
    ] {
        assert_eq!(
            plain(PathBuf::from(path)).as_deref(),
            Some(expected),
            "{path}"
        );
    }
}
#[test]
fn windows_errors_read_like_the_reference() {
    let said = |code: i32, call: &'static str| {
        failure(&io::Error::from_raw_os_error(code), call, Some(r"C:\x")).to_string()
    };
    assert_eq!(
        said(2, "lstat"),
        r"ENOENT: no such file or directory, lstat 'C:\x'"
    );
    assert_eq!(
        said(123, "open"),
        r"ENOENT: no such file or directory, open 'C:\x'"
    );
    assert_eq!(
        said(267, "scandir"),
        r"ENOTDIR: not a directory, scandir 'C:\x'"
    );
    assert_eq!(
        said(267, "lstat"),
        r"ENOENT: no such file or directory, lstat 'C:\x'"
    );
    assert_eq!(
        said(5, "open"),
        r"EPERM: operation not permitted, open 'C:\x'"
    );
    assert_eq!(
        said(32, "open"),
        r"EBUSY: resource busy or locked, open 'C:\x'"
    );
    assert_eq!(said(99_999, "open"), r"UNKNOWN: unknown error, open 'C:\x'");
    let closed = io::Error::from_raw_os_error(6);
    assert_eq!(
        failure(&closed, "read", None).to_string(),
        "EBADF: bad file descriptor, read"
    );
    assert!(absent(&io::Error::from_raw_os_error(3)) && !absent(&io::Error::from_raw_os_error(5)));
}
#[test]
fn file_times_keep_their_instant_on_both_sides_of_1970() {
    let after = UNIX_EPOCH + Duration::from_millis(1_500);
    assert_eq!(stamp(Ok(after)), "1970-01-01T00:00:01.500Z");
    let before = UNIX_EPOCH - Duration::from_millis(1_500);
    assert_eq!(stamp(Ok(before)), "1969-12-31T23:59:58.500Z");
    assert_eq!(
        stamp(Ok(UNIX_EPOCH - Duration::from_secs(2))),
        "1969-12-31T23:59:58.000Z"
    );
}
#[test]
fn a_chunk_reports_where_the_next_one_starts_only_when_there_is_one() {
    let show = |json: Json| json.pretty(&|text| text.to_owned());
    assert_eq!(
        show(chunk("p", 5, 1, b"ab", false)),
        "{\n  \"path\": \"p\",\n  \"size\": 5,\n  \"offset\": 1,\n  \"bytes_read\": 2,\n  \"truncated\": true,\n  \"next_offset\": 3,\n  \"encoding\": \"utf8\",\n  \"data\": \"ab\"\n}"
    );
    assert_eq!(
        show(chunk("p", 3, 1, &[0xff, 0x80], true)),
        "{\n  \"path\": \"p\",\n  \"size\": 3,\n  \"offset\": 1,\n  \"bytes_read\": 2,\n  \"truncated\": false,\n  \"encoding\": \"base64\",\n  \"data\": \"/4A=\"\n}"
    );
}

#[test]
fn a_refusal_is_told_in_the_words_of_the_reference() {
    let outside = Refusal::Outside {
        input: "../x".to_owned(),
        root: r"C:\root".to_owned(),
    };
    assert_eq!(
        outside.to_string(),
        r#"Access denied: path "../x" is outside sandbox directory (C:\root). Set FULL_ACCESS=true to permit arbitrary paths."#
    );
    assert_eq!(
        Refusal::Protected(r"C:\root\.env".to_owned()).to_string(),
        r#"Access denied: "C:\root\.env" is protected server configuration"#
    );
    let told = |refusal: fn(String) -> Refusal| refusal(r"C:\x".to_owned()).to_string();
    assert_eq!(told(Refusal::NoDirectory), r"Directory not found: C:\x");
    assert_eq!(told(Refusal::NotDirectory), r"Not a directory: C:\x");
    assert_eq!(told(Refusal::IsDirectory), r"Path is a directory: C:\x");
    assert_eq!(told(Refusal::Invalid), r"C:\x");
}

#[cfg(windows)]
#[test]
fn a_folder_swapped_after_it_was_judged_gets_no_new_folder() {
    let s = Swapped::new("mkdir");
    let asked = ["flip/new/deep", "flip/deep/new", "flip"];
    let judged = asked.map(|asked| {
        let placed = s.files.place(asked, &s.root, FILE_MKDIR, false);
        placed.unwrap().0
    });
    let mkdir = |i: usize| s.told(s.files.mkdir_at(asked[i], judged[i].clone()));
    assert!(mkdir(0).unwrap().contains("\"created\": true"));
    assert!(fs::metadata(s.at("root/flip/new/deep")).unwrap().is_dir());
    fs::remove_dir_all(s.at("root/flip/new")).unwrap();
    s.swap();
    // The stand is real: made by its name, a folder lands outside.
    fs::create_dir(s.at("root/flip/by-name")).unwrap();
    assert!(fs::metadata(s.at("outside/by-name")).unwrap().is_dir());
    fs::remove_dir(s.at("outside/by-name")).unwrap();
    for (i, asked) in asked.iter().enumerate() {
        assert_eq!(mkdir(i), Err(s.files.outside(asked)), "{}", asked);
    }
    assert!(fs::metadata(s.at("outside/new")).is_err());
    assert!(fs::metadata(s.at("outside/deep/new")).is_err());
}
#[cfg(windows)]
#[test]
fn a_folder_is_not_made_where_a_file_is() {
    let s = Swapped::new("taken");
    let mkdir = |asked: &str| {
        let judged = s.files.place(asked, &s.root, FILE_MKDIR, false).unwrap().0;
        let said = s.told(s.files.mkdir_at(asked, judged));
        said.map_err(|refusal| refusal.to_string())
    };
    let file = s.at("root/flip/inside.txt");
    assert_eq!(
        mkdir("flip/inside.txt"),
        Err(format!("EEXIST: file already exists, mkdir '{file}'"))
    );
    assert_eq!(
        mkdir("flip/inside.txt/a/b"),
        Err(format!("ENOTDIR: not a directory, mkdir '{file}'"))
    );
    // A folder that is there is answered like one that was made.
    assert!(mkdir("flip/deep").is_ok() && mkdir("flip/a/b/c").is_ok() && mkdir("").is_ok());
    assert!(fs::metadata(s.at("root/flip/a/b/c")).unwrap().is_dir());
    let taken = io::Error::from_raw_os_error(183);
    assert_eq!(
        failure(&taken, "mkdir", Some(r"C:\x")).to_string(),
        r"EEXIST: file already exists, mkdir 'C:\x'"
    );
}

/// The names in a folder, in the order of the alphabet.
#[cfg(windows)]
fn listed(dir: &str) -> Vec<String> {
    let names = fs::read_dir(dir).unwrap();
    let mut names: Vec<String> = names
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[cfg(windows)]
#[test]
fn a_folder_swapped_after_it_was_judged_gets_nothing_written() {
    let s = Swapped::new("write");
    let asked = ["flip/inside.txt", "flip/new.txt", "flip/made/new.txt"];
    let judged = asked.map(|asked| {
        let placed = s.files.place(asked, &s.root, FILE_WRITE, false);
        placed.unwrap().0
    });
    let write = |i: usize, append: bool| {
        let target = judged[i].clone();
        s.told(
            s.files
                .write_at(asked[i], target, "written", false, append, None),
        )
    };
    assert!(write(0, false).is_ok() && write(0, true).is_ok() && write(1, true).is_ok());
    let inside = fs::read_to_string(s.at("root/flip/inside.txt")).unwrap();
    assert_eq!(inside, "writtenwritten");
    assert_eq!(
        listed(&s.at("root/flip")),
        ["deep", "inside.txt", "new.txt"]
    );
    fs::remove_file(s.at("root/flip/new.txt")).unwrap();
    s.swap();
    // The stand is real: written by its name, a file lands outside.
    fs::write(s.at("root/flip/by-name.txt"), "x").unwrap();
    fs::remove_file(s.at("outside/by-name.txt")).unwrap();
    for (i, asked) in asked.iter().enumerate() {
        for append in [false, true] {
            let refused = Err(s.files.outside(asked));
            assert_eq!(write(i, append), refused, "{} {append}", asked);
        }
    }
    // Nothing new outside, no temporary file either, and the file of the same name is as it was.
    let outside = s.at("outside");
    assert_eq!(listed(&outside), ["deep", "inside.txt", "only-outside.txt"]);
    let kept = fs::read_to_string(s.at("outside/inside.txt")).unwrap();
    assert!(kept.starts_with(SENTINEL) && kept.len() == OTHER);
}
#[cfg(windows)]
#[test]
fn a_link_to_a_file_is_written_through_and_a_whole_new_file_takes_its_name() {
    let s = Swapped::new("link");
    let (to, link) = (s.at("root/flip/inside.txt"), s.at("root/flip/link.txt"));
    if let Err(error) = std::os::windows::fs::symlink_file(&to, &link) {
        eprintln!("not checked: no symbolic link could be made here ({error})");
        return;
    }
    let write = |append: bool| {
        let placed = s.files.place("flip/link.txt", &s.root, FILE_WRITE, false);
        s.told(
            s.files
                .write_at("flip/link.txt", placed.unwrap().0, "+", false, append, None),
        )
    };
    // More at the end goes where the link leads, as in the reference.
    assert!(write(true).is_ok());
    assert_eq!(fs::read_to_string(&to).unwrap(), format!("{INSIDE}+"));
    // A whole new file takes the name of the link. What the link led to stays as it was.
    assert!(write(false).is_ok());
    assert!(
        !fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(fs::read_to_string(&link).unwrap(), "+");
    assert_eq!(fs::read_to_string(&to).unwrap(), format!("{INSIDE}+"));
}
#[cfg(windows)]
#[test]
fn a_folder_swapped_after_it_was_judged_gets_nothing_replaced() {
    let s = Swapped::new("replace");
    let placed = s
        .files
        .place("flip/inside.txt", &s.root, FILE_REPLACE, false);
    let judged = placed.unwrap().0;
    let replace = || {
        let target = judged.clone();
        let files = &s.files;
        s.told(files.replace_at("flip/inside.txt", target, "words", "WORDS", false, None))
    };
    assert!(replace().is_ok());
    let inside = fs::read_to_string(s.at("root/flip/inside.txt")).unwrap();
    assert_eq!(inside, "inside WORDS\n");
    s.swap();
    // The file of the same name outside has the text that was asked for: by its name it would change.
    assert_eq!(replace(), Err(s.files.outside("flip/inside.txt")));
    let outside = s.at("outside");
    assert_eq!(listed(&outside), ["deep", "inside.txt", "only-outside.txt"]);
    let kept = fs::read_to_string(s.at("outside/inside.txt")).unwrap();
    assert!(kept.starts_with(SENTINEL) && kept.len() == OTHER);
}
#[cfg(windows)]
#[test]
fn a_folder_swapped_after_it_was_judged_gives_and_takes_nothing_in_a_move() {
    let s = Swapped::new("move");
    fs::write(s.at("root/plain.txt"), "plain").unwrap();
    let judge = |asked: &str| {
        let placed = s.files.place(asked, &s.root, FILE_MOVE, true);
        placed.unwrap().0
    };
    let cases = [
        ("flip/inside.txt", "taken.txt", false, "flip/inside.txt"),
        ("plain.txt", "flip/new.txt", false, "flip/new.txt"),
        ("plain.txt", "flip/inside.txt", true, "flip/inside.txt"),
        ("plain.txt", "flip/made/new.txt", false, "flip/made/new.txt"),
    ];
    let judged = cases.map(|(from, to, ..)| (judge(from), judge(to)));
    let link = (judge("flip"), judge("link-moved"));
    let go = |from: &str, to: &str, over: bool, judged: &(String, String)| {
        let (source, target) = judged.clone();
        s.told(s.files.move_at((from, source), (to, target), over))
    };
    // A folder moves into folders that are made for it.
    let deep = (judge("flip/deep"), judge("flip/deeper/deep"));
    assert!(go("flip/deep", "flip/deeper/deep", false, &deep).is_ok());
    let inside = fs::read_to_string(s.at("root/flip/deeper/deep/inside.txt"));
    assert_eq!(inside.unwrap(), INSIDE);
    s.swap();
    // The stand is real: moved by its name, a file lands outside.
    fs::write(s.at("root/by-name.txt"), "x").unwrap();
    fs::rename(s.at("root/by-name.txt"), s.at("root/flip/by-name.txt")).unwrap();
    fs::remove_file(s.at("outside/by-name.txt")).unwrap();
    for (i, (from, to, over, refused)) in cases.into_iter().enumerate() {
        let refused = Err(s.files.outside(refused));
        assert_eq!(go(from, to, over, &judged[i]), refused, "{from} -> {to}");
    }
    // The link itself moves. What it leads to stays where it is.
    assert!(go("flip", "link-moved", false, &link).is_ok());
    assert!(fs::symlink_metadata(s.at("root/flip")).is_err());
    assert!(fs::symlink_metadata(s.at("root/link-moved")).is_ok());
    let outside = s.at("outside");
    assert_eq!(listed(&outside), ["deep", "inside.txt", "only-outside.txt"]);
    let kept = fs::read_to_string(s.at("outside/inside.txt")).unwrap();
    assert!(kept.starts_with(SENTINEL) && kept.len() == OTHER);
    assert_eq!(fs::read_to_string(s.at("root/plain.txt")).unwrap(), "plain");
    assert!(fs::metadata(s.at("root/taken.txt")).is_err());
    // The junction is removed by itself before the stand goes.
    fs::remove_dir(s.at("root/link-moved")).unwrap();
}
#[cfg(windows)]
#[test]
fn what_was_replaced_and_cannot_be_removed_is_left_and_told() {
    let s = Swapped::new("backup");
    fs::write(s.at("root/new.txt"), "new").unwrap();
    fs::create_dir(s.at("root/old")).unwrap();
    fs::write(s.at("root/old/stuck.txt"), "stuck").unwrap();
    let icacls = |path: String, rest: &[&str]| {
        let ran = std::process::Command::new("icacls")
            .arg(path)
            .args(rest)
            .output();
        ran.is_ok_and(|ran| ran.status.success())
    };
    // Nobody may remove the file: neither by its own rights nor by those of its folder.
    let denied = icacls(s.at("root/old/stuck.txt"), &["/deny", "*S-1-1-0:(DE)"])
        && icacls(s.at("root/old"), &["/deny", "*S-1-1-0:(DC)"]);
    let stuck = fs::remove_file(s.at("root/old/stuck.txt")).is_err();
    let judge = |asked: &str| {
        let placed = s.files.place(asked, &s.root, FILE_MOVE, true);
        placed.unwrap().0
    };
    let said = if denied && stuck {
        let (from, to) = (judge("new.txt"), judge("old"));
        Some(s.told(s.files.move_at(("new.txt", from), ("old", to), true)))
    } else {
        None
    };
    let left: Vec<String> = listed(&s.root)
        .into_iter()
        .filter(|name| name.starts_with("old.mcp-backup-"))
        .collect();
    let inside = left.first().map(|left| {
        let file = s.at(&format!("root/{left}/stuck.txt"));
        fs::read_to_string(file).unwrap_or_default()
    });
    // The rights go back before anything is judged, so the stand can be removed.
    for name in left.iter().map(String::as_str).chain(["old"]) {
        let _ = icacls(s.at(&format!("root/{name}")), &["/reset", "/T", "/Q"]);
    }
    let Some(said) = said else {
        eprintln!("not checked: the rights of a file could not be taken away here");
        return;
    };
    let said = said.unwrap();
    assert_eq!(left.len(), 1, "{said}");
    assert!(said.contains("\"replaced\": true"), "{said}");
    let told = format!("\\\\{}\"", left[0]);
    assert!(
        said.contains("\"backup_left\": ") && said.contains(&told),
        "{said}"
    );
    assert_eq!(inside.as_deref(), Some("stuck"));
    assert_eq!(fs::read_to_string(s.at("root/old")).unwrap(), "new");
}
#[cfg(windows)]
#[test]
fn a_folder_swapped_after_it_was_judged_loses_nothing_outside() {
    let s = Swapped::new("delete");
    let judge = |asked: &str| {
        let placed = s.files.place(asked, &s.root, FILE_DELETE, true);
        placed.unwrap().0
    };
    let delete = |asked: &str, judged: &str, deep: bool| {
        s.told(s.files.delete_at(asked, judged.to_owned(), deep))
    };
    // A folder goes with all that is in it, and only when that is asked for.
    fs::create_dir_all(s.at("root/gone/deep")).unwrap();
    fs::write(s.at("root/gone/deep/file.txt"), "x").unwrap();
    let gone = judge("gone");
    let flag = Refusal::Fixed("recursive=true is required to delete a directory");
    assert_eq!(delete("gone", &gone, false), Err(flag));
    assert!(delete("gone", &gone, true).is_ok());
    assert!(fs::metadata(s.at("root/gone")).is_err());
    let asked = ["flip/inside.txt", "flip/deep", "flip"];
    let judged = asked.map(judge);
    s.swap();
    // The stand is real: removed by its name, a file outside goes.
    fs::write(s.at("outside/by-name.txt"), "x").unwrap();
    fs::remove_file(s.at("root/flip/by-name.txt")).unwrap();
    assert!(fs::metadata(s.at("outside/by-name.txt")).is_err());
    for i in 0..2 {
        let refused = Err(s.files.outside(asked[i]));
        assert_eq!(delete(asked[i], &judged[i], true), refused, "{}", asked[i]);
    }
    // The link itself goes. What it led to is not entered and stays.
    assert!(delete(asked[2], &judged[2], true).is_ok());
    assert!(fs::symlink_metadata(s.at("root/flip")).is_err());
    let outside = s.at("outside");
    assert_eq!(listed(&outside), ["deep", "inside.txt", "only-outside.txt"]);
    assert_eq!(listed(&s.at("outside/deep")), ["inside.txt"]);
    let kept = fs::read_to_string(s.at("outside/inside.txt")).unwrap();
    assert!(kept.starts_with(SENTINEL) && kept.len() == OTHER);
    // Nothing that holds FILES_ROOT goes, whatever else may be said about it.
    let root = Refusal::Fixed("Refusing to delete FILES_ROOT or a directory that contains it");
    assert_eq!(delete(".", &s.root, true), Err(root.clone()));
    assert_eq!(delete("..", &s.base, true), Err(root));
    let volume = Refusal::Fixed("Refusing to delete a filesystem root directory");
    assert_eq!(delete("/", &s.root[..3], true), Err(volume));
    assert!(fs::metadata(s.at("root/kept/inside.txt")).is_ok());
}
#[cfg(windows)]
#[test]
fn a_tree_deeper_than_a_call_stack_is_made_searched_and_removed() {
    let s = Swapped::new("depth");
    let deep = format!("x{}", "/x".repeat(399));
    // A thread with a small stack: a walk that took a call frame for every level would not fit.
    let small = std::thread::Builder::new().stack_size(256 * 1024);
    let done = std::thread::scope(|scope| {
        let work = small.spawn_scoped(scope, || {
            s.files.mkdir(&deep, &s.root).unwrap();
            let leaf = s.at(&format!("root/{deep}/leaf.txt"));
            fs::write(verbatim(&leaf), "x").unwrap();
            let found = s
                .files
                .search("x", &s.root, Some("leaf.*"), None, false, 10);
            let found = s.told(found).unwrap();
            assert!(found.contains("leaf.txt"), "{found}");
            s.files.delete("x", &s.root, true).unwrap();
        });
        work.unwrap().join()
    });
    assert!(done.is_ok());
    assert!(fs::metadata(s.at("root/x")).is_err());
}
