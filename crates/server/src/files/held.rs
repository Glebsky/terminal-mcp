//! What is open and where it physically is: asked of the open handle and not of the name, which may
//! lead elsewhere a moment later.
use super::error::absent;
use mcp_terminal_core::paths;
use mcp_terminal_handles as handles;
use std::{
    fs::{File, Metadata, OpenOptions},
    io,
    path::PathBuf,
};

// Windows file attributes.
const DIRECTORY: u32 = 0x10;
const REPARSE_POINT: u32 = 0x400;

/// What a path is opened for.
#[derive(Clone, Copy)]
pub(super) enum Want {
    /// What it is. Nothing of its content is read through such a handle.
    Facts,
    /// The entries of a directory.
    Entries,
    /// The bytes of a file, as Node opens for reading: a directory opens too, and is refused afterwards.
    Bytes,
}

/// Something that is open, and where it physically is: asked of the open handle and not of the name,
/// which may lead elsewhere a moment later. What is read after the place was judged is read from this
/// handle, so nothing can be put in its place in between. `None`: Windows does not say where it is,
/// and it counts as being outside.
pub(super) struct Held {
    pub(super) file: File,
    pub(super) real: Option<String>,
}

/// Opens `path`. A link at its end is opened itself unless `follow`.
pub(super) fn hold(path: &str, want: Want, follow: bool) -> io::Result<Held> {
    let mut options = OpenOptions::new();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const BACKUP_SEMANTICS: u32 = 0x0200_0000; // A directory opens, too.
        const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        const LIST_DIRECTORY: u32 = 0x0001;
        const SYNCHRONIZE: u32 = 0x0010_0000;
        match want {
            Want::Facts => options.access_mode(0),
            Want::Entries => options.access_mode(LIST_DIRECTORY | SYNCHRONIZE),
            Want::Bytes => options.read(true),
        };
        let link = if follow { 0 } else { OPEN_REPARSE_POINT };
        options.custom_flags(BACKUP_SEMANTICS | link);
    }
    #[cfg(not(windows))]
    {
        let _ = (want, follow);
        options.read(true);
    }
    // A file that another call is replacing at this moment (its old self is pending delete) has no
    // final path. The name is opened again, twice at most, for the file that takes its place.
    let mut tries = 0;
    loop {
        let file = options.open(verbatim(path))?;
        let real = handles::location(&file).ok().and_then(plain);
        if real.is_some() || tries == 2 {
            return Ok(Held { file, real });
        }
        tries += 1;
        drop(file);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// A directory opened for its entries. Something else under the name answers what `scandir` of the
/// reference answers for it, also when it may not be read.
pub(super) fn enter(dir: &str, follow: bool) -> io::Result<Held> {
    let is_dir = |held: &Held| {
        let facts = held.file.metadata();
        facts.is_ok_and(|meta| attributes(&meta) & DIRECTORY != 0)
    };
    match hold(dir, Want::Entries, follow) {
        Err(error) if error.raw_os_error() == Some(5) => match hold(dir, Want::Facts, follow) {
            Ok(held) if !is_dir(&held) => Err(io::Error::from_raw_os_error(267)),
            _ => Err(error),
        },
        other => other,
    }
}

/// Whether what is open is a link. What cannot be asked counts as one: it is not read.
pub(super) fn link(held: &Held) -> bool {
    let facts = held.file.metadata();
    !facts.is_ok_and(|meta| attributes(&meta) & REPARSE_POINT == 0)
}

/// Where `path`, the entry `name` of the open directory `dir`, leads: `realTarget` of the reference,
/// asked of a handle of the entry. The handle is handed back for what else is asked about the entry.
pub(super) fn leads(dir: &Held, name: &str, path: &str) -> (Option<Held>, Option<String>) {
    match hold(path, Want::Facts, true) {
        Ok(opened) => {
            let real = opened.real.clone();
            (Some(opened), real)
        }
        // Nothing is there any more: it would be where its directory is. A link that leads nowhere is
        // there, and where it leads is not known.
        Err(error) if absent(&error) => match hold(path, Want::Facts, false) {
            Err(error) if absent(&error) => {
                (None, dir.real.as_deref().map(|dir| paths::join(dir, name)))
            }
            _ => (None, None),
        },
        Err(_) => (None, None),
    }
}

pub(super) struct Found {
    pub(super) name: String,
    /// Any reparse point: listed as a link and never followed, as the reference lists it.
    pub(super) link: bool,
    pub(super) dir: bool,
}

/// One open directory in the order Windows returns it.
pub(super) fn scan(dir: &File) -> io::Result<Vec<Found>> {
    let found = handles::entries(dir)?.into_iter().map(|entry| Found {
        name: entry.name.to_string_lossy().into_owned(),
        link: entry.attributes & REPARSE_POINT != 0,
        dir: entry.attributes & DIRECTORY != 0,
    });
    Ok(found.collect())
}

#[cfg(windows)]
fn attributes(meta: &Metadata) -> u32 {
    std::os::windows::fs::MetadataExt::file_attributes(meta)
}
#[cfg(not(windows))]
fn attributes(meta: &Metadata) -> u32 {
    let kind = meta.file_type();
    if kind.is_symlink() {
        REPARSE_POINT
    } else if kind.is_dir() {
        DIRECTORY
    } else {
        0
    }
}

/// The path as Node hands it to Windows (`toNamespacedPath`): taken literally, so a device name or a
/// trailing dot is an ordinary file name and a long path is not cut short.
pub(super) fn verbatim(path: &str) -> PathBuf {
    let bytes = path.as_bytes();
    let share = path
        .strip_prefix(r"\\")
        .filter(|rest| !rest.starts_with(['?', '.']));
    if let Some(share) = share {
        PathBuf::from(format!(r"\\?\UNC\{share}"))
    } else if bytes.len() > 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && bytes[2] == b'\\'
    {
        PathBuf::from(format!(r"\\?\{path}"))
    } else {
        PathBuf::from(path)
    }
}

/// A path Windows returned, without the prefix that only says it is literal.
pub(super) fn plain(path: PathBuf) -> Option<String> {
    let text = path.into_os_string().into_string().ok()?;
    Some(match text.strip_prefix(r"\\?\UNC\") {
        Some(share) => format!(r"\\{share}"),
        None => match text.strip_prefix(r"\\?\") {
            Some(rest) => rest.to_owned(),
            None => text,
        },
    })
}

/// What was opened or made under an open folder, with where it physically is.
pub(super) fn held(file: File) -> Held {
    let real = handles::location(&file).ok().and_then(plain);
    Held { file, real }
}

/// Whether what is open is a directory.
pub(super) fn is_folder(held: &Held) -> bool {
    let facts = held.file.metadata();
    facts.is_ok_and(|meta| attributes(&meta) & DIRECTORY != 0)
}
