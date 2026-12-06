//! The three questions and the three changes on a real disk. The changes are the probe of SPEC-011 R3b:
//! what Windows lets be made, renamed and removed through an open handle, whatever becomes of a name.
//! A junction needs no privilege. A symbolic link is tried, and where
//! this Windows does not let the test make one, that is said aloud and the link is left out.
#![cfg(windows)]

use mcp_terminal_handles::{
    Entry, Existing, Kind, Request, entries, link_target, location, open_in, remove, rename_into,
};
use std::{
    cell::RefCell,
    ffi::OsStr,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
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
    // On Windows this clears the one read-only attribute and opens the file to nobody else.
    #[allow(clippy::permissions_set_readonly_false)]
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

// The probe of SPEC-011 R3b. Every change below goes through a handle of the folder or of the object.
const DELETE: u32 = 0x0001_0000;
const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const SHARE_ALL: u32 = 7;
const NAME_TAKEN: i32 = 183;
const ACCESS_DENIED: i32 = 5;

fn n(name: &str) -> &OsStr {
    OsStr::new(name)
}
fn want(access: u32, existing: Existing, kind: Kind) -> Request {
    Request {
        access,
        share: SHARE_ALL,
        existing,
        kind,
    }
}
/// Open what is under `name` itself, with the right to rename and to remove it.
fn grab(directory: &File, name: &str) -> File {
    open_in(
        directory,
        n(name),
        want(DELETE, Existing::Open, Kind::Either),
    )
    .unwrap()
}
fn code<T>(result: io::Result<T>) -> Option<i32> {
    result.err().and_then(|error| error.raw_os_error())
}
fn read_only(path: &Path, on: bool) {
    let mut permissions = fs::metadata(path).unwrap().permissions();
    permissions.set_readonly(on);
    fs::set_permissions(path, permissions).unwrap();
}
fn gone(path: &Path) -> bool {
    fs::symlink_metadata(path).is_err()
}

#[test]
fn a_name_is_made_under_the_open_folder_wherever_the_name_of_the_folder_leads_now() {
    let s = Stand::new("made");
    s.dir("inside");
    s.dir("outside");
    let flip = s.junction("flip", &s.at("inside"));
    // The handle has the right to list and no other: what may be made is asked of the folder.
    let dir = open_to_list(&flip);
    s.junction("flip", &s.at("outside"));
    let new = want(GENERIC_WRITE, Existing::Create, Kind::File);
    let mut file = open_in(&dir, n("new ёж.txt"), new).unwrap();
    file.write_all(b"made inside").unwrap();
    drop(file);
    let folder = want(LIST_DIRECTORY, Existing::Create, Kind::Directory);
    let sub = open_in(&dir, n("sub"), folder).unwrap();
    let new = want(GENERIC_WRITE, Existing::Create, Kind::File);
    let deep = open_in(&sub, n("deep.txt"), new).unwrap();
    let inside = fs::canonicalize(s.at("inside")).unwrap();
    assert_eq!(location(&sub).unwrap(), inside.join("sub"));
    assert_eq!(location(&deep).unwrap(), inside.join(r"sub\deep.txt"));
    assert_eq!(
        fs::read_to_string(s.at("inside/new ёж.txt")).unwrap(),
        "made inside"
    );
    // Win32 sends `NUL` to a device and drops a dot at the end. Under a handle both are plain names.
    for name in ["NUL", "dot."] {
        let plain = open_in(&dir, n(name), want(DELETE, Existing::Create, Kind::File)).unwrap();
        assert!(names(&dir).iter().any(|found| found == name), "{name}");
        remove(&plain).unwrap();
    }
    assert_eq!(names(&dir), ["new ёж.txt", "sub"]);
    assert_eq!(fs::read_dir(s.at("outside")).unwrap().count(), 0);
}

#[test]
fn a_taken_name_is_not_made_again_and_a_link_is_opened_itself() {
    let s = Stand::new("taken");
    let to = s.dir("to");
    s.file("to/a.txt", "a");
    s.file("b.txt", "b");
    s.junction("jn", &to);
    let dir = open_to_list(&s.base);
    // Windows names a taken name with 183, and with 5 where a file is asked for and a folder is there.
    let taken = [
        ("b.txt", NAME_TAKEN),
        ("B.TXT", NAME_TAKEN),
        ("to", ACCESS_DENIED),
        ("jn", ACCESS_DENIED),
    ];
    for (name, refusal) in taken {
        let file = want(GENERIC_WRITE, Existing::Create, Kind::File);
        let folder = want(LIST_DIRECTORY, Existing::Create, Kind::Directory);
        let made = (
            code(open_in(&dir, n(name), file)),
            code(open_in(&dir, n(name), folder)),
        );
        assert_eq!(made, (Some(refusal), Some(NAME_TAKEN)), "{name}");
    }
    let any = || want(GENERIC_READ, Existing::Open, Kind::Either);
    assert_eq!(code(open_in(&dir, n("none"), any())), Some(2));
    // A link is what is opened, not the folder it leads to.
    let link = open_in(&dir, n("jn"), want(0, Existing::Open, Kind::Either)).unwrap();
    assert_eq!(
        location(&link).unwrap(),
        fs::canonicalize(&s.base).unwrap().join("jn")
    );
    assert_eq!(short(&link_target(&link).unwrap()), to);
    assert_ne!(
        link.metadata().unwrap().file_attributes() & REPARSE_POINT,
        0
    );
    // What is there is opened, and what is not there is made, when that is asked.
    let either = |access| want(access, Existing::OpenOrCreate, Kind::File);
    let mut words = String::new();
    let mut there = open_in(&dir, n("b.txt"), either(GENERIC_READ)).unwrap();
    there.read_to_string(&mut words).unwrap();
    assert_eq!(words, "b");
    drop(open_in(&dir, n("c.txt"), either(GENERIC_WRITE)).unwrap());
    assert_eq!(fs::read(s.at("c.txt")).unwrap(), b"");
    // A folder is not opened as a file, nor a file as a folder.
    let as_file = want(GENERIC_READ, Existing::Open, Kind::File);
    let as_folder = want(LIST_DIRECTORY, Existing::Open, Kind::Directory);
    assert_eq!(code(open_in(&dir, n("to"), as_file)), Some(ACCESS_DENIED));
    assert_eq!(code(open_in(&dir, n("b.txt"), as_folder)), Some(267));
    // A name is one name: no path, no way up, and nothing is made without saying what.
    for name in ["", ".", "..", r"to\a.txt", "to/a.txt", r"..\x", "a\0b"] {
        let refused = open_in(&dir, n(name), any()).unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::InvalidInput, "{name:?}");
    }
    let unsaid = want(GENERIC_WRITE, Existing::Create, Kind::Either);
    let refused = open_in(&dir, n("x"), unsaid).unwrap_err();
    assert_eq!(refused.kind(), io::ErrorKind::InvalidInput);
}

#[test]
fn an_open_object_is_renamed_into_an_open_folder() {
    let s = Stand::new("renamed");
    s.dir("inside");
    s.dir("outside");
    s.dir("from/tree/deep");
    s.file("from/a.txt", "a");
    s.file("from/b.txt", "b");
    s.file("from/tree/deep/x.txt", "x");
    s.file("inside/taken.txt", "old");
    let locked = s.file("inside/locked.txt", "locked");
    read_only(&locked, true);
    let flip = s.junction("flip", &s.at("inside"));
    let to = open_to_list(&flip);
    s.junction("flip", &s.at("outside"));
    let from = open_to_list(&s.at("from"));
    let inside = fs::canonicalize(s.at("inside")).unwrap();
    // Into another folder, under another name. The handle goes with the file.
    let a = grab(&from, "a.txt");
    rename_into(&a, &to, n("moved ёж.txt"), false).unwrap();
    assert_eq!(location(&a).unwrap(), inside.join("moved ёж.txt"));
    assert!(gone(&s.at("from/a.txt")));
    // A taken name is kept unless the caller says to replace it. A read-only file is not replaced.
    let b = grab(&from, "b.txt");
    let kept = rename_into(&b, &to, n("taken.txt"), false);
    assert_eq!(code(kept), Some(NAME_TAKEN));
    assert_eq!(fs::read_to_string(s.at("inside/taken.txt")).unwrap(), "old");
    let kept = rename_into(&b, &to, n("locked.txt"), true);
    assert_eq!(code(kept), Some(ACCESS_DENIED));
    rename_into(&b, &to, n("taken.txt"), true).unwrap();
    assert_eq!(fs::read_to_string(s.at("inside/taken.txt")).unwrap(), "b");
    assert_eq!(fs::read_to_string(&locked).unwrap(), "locked");
    // Only the case of the name, in the folder where the file is.
    rename_into(&a, &to, n("MOVED ЁЖ.txt"), false).unwrap();
    assert!(names(&to).iter().any(|name| name == "MOVED ЁЖ.txt"));
    // A folder goes with all it holds.
    let tree = grab(&from, "tree");
    rename_into(&tree, &to, n("tree"), false).unwrap();
    assert_eq!(
        fs::read_to_string(s.at("inside/tree/deep/x.txt")).unwrap(),
        "x"
    );
    assert_eq!(names(&from), Vec::<String>::new());
    // Without the right to take a file from its place the handle renames nothing.
    let read = want(GENERIC_READ, Existing::Open, Kind::File);
    let bare = open_in(&to, n("taken.txt"), read).unwrap();
    let kept = rename_into(&bare, &to, n("other.txt"), false);
    assert_eq!(code(kept), Some(ACCESS_DENIED));
    for name in ["", "..", r"x\y", "x/y"] {
        let refused = rename_into(&b, &to, n(name), true).unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::InvalidInput, "{name:?}");
    }
    // The name of the folder led outside the whole time, and nothing came there.
    assert_eq!(fs::read_dir(s.at("outside")).unwrap().count(), 0);
    read_only(&locked, false);
}

#[test]
fn an_open_object_is_removed_itself_and_not_what_it_leads_to() {
    let s = Stand::new("removed");
    s.dir("d/full");
    s.dir("d/empty");
    let target = s.dir("target");
    s.file("target/keep.txt", "keep");
    s.file("d/a.txt", "a");
    s.file("d/full/x.txt", "x");
    read_only(&s.file("d/locked.txt", "locked"), true);
    s.junction("d/jn", &target);
    let dir = open_to_list(&s.at("d"));
    // The name is free when the handle that removed the file is closed, though another has the file.
    let mut other = open(&s.at("d/a.txt"));
    let a = grab(&dir, "a.txt");
    remove(&a).unwrap();
    drop(a);
    assert!(gone(&s.at("d/a.txt")));
    let mut words = String::new();
    other.read_to_string(&mut words).unwrap();
    assert_eq!(words, "a");
    drop(other);
    // A read-only file goes too, as it does for the TS server.
    remove(&grab(&dir, "locked.txt")).unwrap();
    // A link goes itself: the folder it led to keeps what it holds.
    remove(&grab(&dir, "jn")).unwrap();
    assert!(gone(&s.at("d/jn")));
    assert_eq!(fs::read_to_string(target.join("keep.txt")).unwrap(), "keep");
    // A folder goes when it is empty.
    assert_eq!(code(remove(&grab(&dir, "full"))), Some(145));
    remove(&grab(&dir, "empty")).unwrap();
    assert_eq!(names(&dir), ["full"]);
    // Without the right to remove, nothing is removed.
    let listed = want(LIST_DIRECTORY, Existing::Open, Kind::Directory);
    let bare = open_in(&dir, n("full"), listed).unwrap();
    assert_eq!(code(remove(&bare)), Some(ACCESS_DENIED));
}
