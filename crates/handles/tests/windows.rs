//! The three questions on a real disk. A junction needs no privilege. A symbolic link is tried, and where
//! this Windows does not let the test make one, that is said aloud and the link is left out.
#![cfg(windows)]

use mcp_terminal_handles::{Entry, entries, link_target, location};
use std::{
    cell::RefCell,
    fs::{self, File, OpenOptions},
    io::Read,
    os::windows::fs::{MetadataExt, OpenOptionsExt, symlink_dir, symlink_file},
    path::{Path, PathBuf},
    process::Command,
};

const BACKUP_SEMANTICS: u32 = 0x0200_0000;
const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const LIST_DIRECTORY: u32 = 0x0001;
const SYNCHRONIZE: u32 = 0x0010_0000;
const DIRECTORY: u32 = 0x10;
const REPARSE_POINT: u32 = 0x400;

/// A path without the prefix that only says it is literal.
fn short(path: &Path) -> PathBuf {
    PathBuf::from(path.to_str().unwrap().trim_start_matches(r"\\?\"))
}

/// A folder of its own for one test. It is removed afterwards, every link first and by itself.
struct Stand {
    base: PathBuf,
    links: RefCell<Vec<PathBuf>>,
}
impl Stand {
    fn new(name: &str) -> Self {
        let base = std::env::temp_dir().join(format!("mcp-handles-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let base = short(&fs::canonicalize(&base).unwrap());
        Self {
            base,
            links: RefCell::default(),
        }
    }
    fn at(&self, rest: &str) -> PathBuf {
        self.base.join(rest.replace('/', "\\"))
    }
    fn dir(&self, rest: &str) -> PathBuf {
        let path = self.at(rest);
        fs::create_dir_all(&path).unwrap();
        path
    }
    fn file(&self, rest: &str, words: &str) -> PathBuf {
        let path = self.at(rest);
        fs::write(&path, words).unwrap();
        path
    }
    /// `name` becomes a junction to `to`. A junction that is there under the name is taken off first.
    fn junction(&self, name: &str, to: &Path) -> PathBuf {
        let link = self.at(name);
        let _ = fs::remove_dir(&link);
        let made = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(to)
            .output()
            .unwrap();
        assert!(made.status.success(), "mklink: {made:?}");
        self.links.borrow_mut().push(link.clone());
        link
    }
}
impl Drop for Stand {
    fn drop(&mut self) {
        for link in self.links.borrow().iter() {
            let _ = fs::remove_dir(link);
        }
        // The literal form reaches paths that are longer than Windows otherwise takes.
        if let Ok(literal) = fs::canonicalize(&self.base) {
            let _ = fs::remove_dir_all(literal);
        }
    }
}

/// Open as the file tools open what they read.
fn open(path: &Path) -> File {
    OpenOptions::new()
        .read(true)
        .custom_flags(BACKUP_SEMANTICS)
        .open(path)
        .unwrap()
}
/// Open for the entries of a directory, with no other right.
fn open_to_list(path: &Path) -> File {
    let mut options = OpenOptions::new();
    options
        .access_mode(LIST_DIRECTORY | SYNCHRONIZE)
        .custom_flags(BACKUP_SEMANTICS);
    options.open(path).unwrap()
}
/// Open what is under the name itself, a link too, with no right to its content.
fn open_itself(path: &Path) -> File {
    let mut options = OpenOptions::new();
    options
        .access_mode(0)
        .custom_flags(BACKUP_SEMANTICS | OPEN_REPARSE_POINT);
    options.open(path).unwrap()
}
fn names(directory: &File) -> Vec<String> {
    let found = entries(directory).unwrap().into_iter();
    found
        .map(|entry| entry.name.into_string().unwrap())
        .collect()
}

#[test]
fn an_open_handle_is_where_canonicalize_finds_its_path() {
    let s = Stand::new("location");
    let dir = s.dir("real/deep");
    let file = s.file("real/deep/a.txt", "a");
    let through = s.junction("link", &s.at("real"));
    let literal = fs::canonicalize(&s.base).unwrap();
    // Longer than the room that is tried first, and than what Windows takes without the literal form.
    let long = ["x", "y", "z", "w", "v"]
        .iter()
        .fold(literal.clone(), |path, name| path.join(name.repeat(120)));
    fs::create_dir_all(&long).unwrap();
    assert!(long.as_os_str().len() > 600);
    for path in [
        dir,
        file,
        through.clone(),
        through.join(r"deep\a.txt"),
        s.base.clone(),
        long,
    ] {
        let handle = open(&path);
        assert_eq!(
            location(&handle).unwrap(),
            fs::canonicalize(&path).unwrap(),
            "{path:?}"
        );
        // With no right to the content it is the same.
        let mut options = OpenOptions::new();
        options.access_mode(0).custom_flags(BACKUP_SEMANTICS);
        let bare = options.open(&path).unwrap();
        assert_eq!(
            location(&bare).unwrap(),
            location(&handle).unwrap(),
            "{path:?}"
        );
    }
    // A link that is open itself is where the link is, not where it leads.
    assert_eq!(
        location(&open_itself(&through)).unwrap(),
        literal.join("link")
    );
    assert_eq!(location(&open(&through)).unwrap(), literal.join("real"));
}

#[test]
fn a_handle_stays_with_what_was_opened_when_its_name_is_turned_elsewhere() {
    let s = Stand::new("stays");
    s.dir("inside");
    s.dir("outside");
    s.file("inside/a.txt", "inside");
    s.file("inside/only-inside.txt", "");
    s.file("outside/a.txt", "OUTSIDE");
    s.file("outside/only-outside.txt", "");
    let flip = s.junction("flip", &s.at("inside"));
    let mut file = open(&flip.join("a.txt"));
    let dir = open_to_list(&flip);
    s.junction("flip", &s.at("outside"));
    // By its name it is the other folder now.
    assert_eq!(fs::read_to_string(flip.join("a.txt")).unwrap(), "OUTSIDE");
    assert_eq!(
        location(&open(&flip)).unwrap(),
        fs::canonicalize(s.at("outside")).unwrap()
    );
    assert_eq!(names(&open_to_list(&flip)), ["a.txt", "only-outside.txt"]);
    // The handles are where they were, and give what they gave.
    assert_eq!(
        location(&file).unwrap(),
        fs::canonicalize(s.at("inside/a.txt")).unwrap()
    );
    assert_eq!(
        location(&dir).unwrap(),
        fs::canonicalize(s.at("inside")).unwrap()
    );
    assert_eq!(names(&dir), ["a.txt", "only-inside.txt"]);
    let mut words = String::new();
    file.read_to_string(&mut words).unwrap();
    assert_eq!(words, "inside");
    // A file that is moved takes its handle along: the handle says where the file is now.
    fs::rename(s.at("inside/a.txt"), s.at("outside/moved.txt")).unwrap();
    assert_eq!(
        location(&file).unwrap(),
        fs::canonicalize(s.at("outside/moved.txt")).unwrap()
    );
}

#[test]
fn a_directory_is_listed_through_its_handle_as_read_dir_lists_it_by_name() {
    let s = Stand::new("entries");
    let dir = s.dir("many");
    assert_eq!(entries(&open_to_list(&dir)).unwrap(), []);
    // More than Windows hands over at once, many times over.
    for i in 0..1500 {
        fs::write(
            dir.join(format!("{i:04}-{}.txt", "long-имя-".repeat(20))),
            "",
        )
        .unwrap();
    }
    for name in [
        ".dot",
        "UPPER",
        "ёж \u{1f600}",
        "sp ace",
        "a.b.c",
        "read-only",
    ] {
        fs::write(dir.join(name), "x").unwrap();
    }
    let mut locked = fs::metadata(dir.join("read-only")).unwrap().permissions();
    locked.set_readonly(true);
    fs::set_permissions(dir.join("read-only"), locked.clone()).unwrap();
    s.dir("many/sub");
    s.junction("many/jn", &s.at("many/sub"));
    let by_name: Vec<Entry> = fs::read_dir(&dir)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            Entry {
                name: entry.file_name(),
                attributes: entry.metadata().unwrap().file_attributes(),
            }
        })
        .collect();
    let by_handle = entries(&open_to_list(&dir)).unwrap();
    assert_eq!(by_handle.len(), 1508);
    assert_eq!(by_handle, by_name);
    // A handle that was opened for reading lists the same, and a second time from the start.
    let read = open(&dir);
    assert_eq!(entries(&read).unwrap(), by_name);
    assert_eq!(entries(&read).unwrap(), by_name);
    let of = |name: &str| {
        by_handle
            .iter()
            .find(|entry| entry.name == name)
            .unwrap()
            .attributes
    };
    assert_eq!(
        of("jn") & (DIRECTORY | REPARSE_POINT),
        DIRECTORY | REPARSE_POINT
    );
    assert_eq!(of("sub") & (DIRECTORY | REPARSE_POINT), DIRECTORY);
    assert_eq!(of("read-only") & (DIRECTORY | REPARSE_POINT | 1), 1);
    locked.set_readonly(false);
    fs::set_permissions(dir.join("read-only"), locked).unwrap();
}

#[test]
fn what_is_not_a_directory_or_may_not_be_listed_has_no_entries() {
    let s = Stand::new("refused");
    let file = s.file("a.txt", "a");
    // The answer of `read_dir`, in whose place the handle is asked.
    assert_eq!(fs::read_dir(&file).unwrap_err().raw_os_error(), Some(267));
    assert_eq!(entries(&open(&file)).unwrap_err().raw_os_error(), Some(267));
    assert_eq!(
        entries(&open_itself(&file)).unwrap_err().raw_os_error(),
        Some(267)
    );
    // A handle without the right to list is refused: it is not an empty directory.
    let dir = s.dir("d");
    s.file("d/x", "");
    assert!(entries(&open_itself(&dir)).is_err());
    assert_eq!(names(&open_to_list(&dir)), ["x"]);
}

#[test]
fn a_link_leads_where_read_link_says_it_leads() {
    let s = Stand::new("link");
    let to = s.dir("to");
    let file = s.file("to/a.txt", "a");
    let junction = s.junction("jn", &to);
    let by_handle = |link: &Path| short(&link_target(&open_itself(link)).unwrap());
    assert_eq!(
        by_handle(&junction),
        short(&fs::read_link(&junction).unwrap())
    );
    assert_eq!(by_handle(&junction), to);
    // What is not a link has no target, and a link that was followed is not one.
    assert!(link_target(&open_itself(&file)).is_err() && link_target(&open_itself(&to)).is_err());
    assert!(link_target(&open(&junction)).is_err());
    // Symbolic links, where this Windows lets the test make them.
    let made = [
        ("absolute.lnk", symlink_file(&file, s.at("absolute.lnk"))),
        (
            "relative.lnk",
            symlink_file(r"to\a.txt", s.at("relative.lnk")),
        ),
        ("folder.lnk", symlink_dir(&to, s.at("folder.lnk"))),
    ];
    for (name, made) in made {
        match made {
            Ok(()) => {
                let link = s.at(name);
                s.links.borrow_mut().push(link.clone());
                assert_eq!(
                    by_handle(&link),
                    short(&fs::read_link(&link).unwrap()),
                    "{name}"
                );
            }
            Err(error) => {
                eprintln!("{name} is not checked: no symbolic link could be made here ({error})")
            }
        }
    }
}
