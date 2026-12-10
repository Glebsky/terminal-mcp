//! Why a call is refused, in the words of the TS reference. A refusal is a value until it is told to
//! the client: its text is put together here and nowhere else.
use std::{fmt, io};

/// Why a file tool refuses a call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// The path is, or leads, outside FILES_ROOT.
    Outside { input: String, root: String },
    /// The path is server configuration.
    Protected(String),
    /// Windows refused a call. It is named as Node names it: the code, what the code says, the call
    /// of Node and the path the call was about.
    System {
        code: &'static str,
        text: &'static str,
        call: &'static str,
        path: Option<String>,
        /// The name a rename was to give.
        to: Option<String>,
    },
    /// Nothing that can be opened is under the name of a working directory.
    NoDirectory(String),
    /// Something else than a directory is under that name.
    NotDirectory(String),
    /// A directory is where a file was to be read.
    IsDirectory(String),
    /// A pattern or an expression of the caller cannot be used. The words are those of the check.
    Invalid(String),
    /// More bytes than `MAX_FILE_BYTES`. `what` has them: `Write`, `File` or `Result`.
    TooLarge { what: &'static str, most: u64 },
    /// The file is not UTF-8 text, so a replace would spoil it. It is named as the caller named it.
    NotUtf8(String),
    /// The text to replace is not in the file.
    NotFound(String),
    /// The text to replace is in the file more than once, and one place was asked for.
    Repeated { times: u64, input: String },
    /// What a tool never does, or does only when it is asked to. The words are those of the reference.
    Fixed(&'static str),
    /// Something has the name a move was to give, and the caller did not ask to replace it.
    Taken(String),
    /// SPEC-016 FR-4: the file is not the version the caller read.
    Conflict(String),
    /// SPEC-016 FR-5: one edit of a series cannot be made; nothing was written.
    Edit { index: usize, why: Box<Refusal> },
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Outside { input, root } => write!(
                f,
                "Access denied: path \"{input}\" is outside sandbox directory ({root}). Set FULL_ACCESS=true to permit arbitrary paths."
            ),
            Self::Protected(target) => write!(
                f,
                "Access denied: \"{target}\" is protected server configuration"
            ),
            Self::System {
                code,
                text,
                call,
                path,
                to,
            } => match (path, to) {
                (Some(path), Some(to)) => write!(f, "{code}: {text}, {call} '{path}' -> '{to}'"),
                (Some(path), None) => write!(f, "{code}: {text}, {call} '{path}'"),
                _ => write!(f, "{code}: {text}, {call}"),
            },
            Self::NoDirectory(target) => write!(f, "Directory not found: {target}"),
            Self::NotDirectory(target) => write!(f, "Not a directory: {target}"),
            Self::IsDirectory(target) => write!(f, "Path is a directory: {target}"),
            Self::Invalid(words) => f.write_str(words),
            Self::TooLarge { what, most } => write!(f, "{what} exceeds MAX_FILE_BYTES ({most})"),
            Self::NotUtf8(input) => write!(
                f,
                "File \"{input}\" is not valid UTF-8 (for example cp1251), so file_replace would corrupt it. Read it with encoding=base64 and write it back with file_write instead."
            ),
            Self::NotFound(input) => write!(
                f,
                "Target content was not found in file \"{input}\". Verify exact whitespace, indentation, and newlines."
            ),
            Self::Fixed(words) => f.write_str(words),
            Self::Taken(to) => write!(
                f,
                "Destination already exists: {to}. Set overwrite=true to replace it."
            ),
            Self::Conflict(input) => write!(
                f,
                "CONFLICT: \"{input}\" has changed since it was read (expected_fingerprint does not match). Read it again and retry."
            ),
            Self::Edit { index, why } => write!(
                f,
                "Edit {index} cannot be applied, nothing was written: {why}"
            ),
            Self::Repeated { times, input } => write!(
                f,
                "Target content appears {times} times in file \"{input}\". Provide more unique surrounding context or set allow_multiple: true."
            ),
        }
    }
}

/// A Windows error in the words of the reference: `ENOENT: no such file or directory, open 'C:\x'`.
pub(super) fn failure(error: &io::Error, call: &'static str, path: Option<&str>) -> Refusal {
    let (code, text) = errno(error, call);
    Refusal::System {
        code,
        text,
        call,
        path: path.map(str::to_owned),
        to: None,
    }
}

/// A Windows error about a rename in the words of the reference: `..., rename 'C:\a' -> 'C:\b'`.
pub(super) fn moved(error: &io::Error, from: &str, to: &str) -> Refusal {
    let (code, text) = errno(error, "rename");
    Refusal::System {
        code,
        text,
        call: "rename",
        path: Some(from.to_owned()),
        to: Some(to.to_owned()),
    }
}

/// The code of an error and what Node says about it.
pub(super) type Words = (&'static str, &'static str);
pub(super) const EEXIST: Words = ("EEXIST", "file already exists");
pub(super) const ENOTDIR: Words = ("ENOTDIR", "not a directory");
pub(super) const EISDIR: Words = ("EISDIR", "illegal operation on a directory");
pub(super) const EPERM: Words = ("EPERM", "operation not permitted");
pub(super) const EINVAL: Words = ("EINVAL", "invalid argument");

/// An error the reference names where Windows names none, or names another one.
pub(super) fn node(words: Words, call: &'static str, path: Option<&str>) -> Refusal {
    Refusal::System {
        code: words.0,
        text: words.1,
        call,
        path: path.map(str::to_owned),
        to: None,
    }
}

/// Nothing is there (`ENOENT` of the reference).
pub(super) fn absent(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error(),
        Some(2 | 3 | 15 | 123 | 126 | 161 | 203 | 267 | 4392)
    )
}

/// A Windows error as Node names it: the code and what the code says.
pub(super) fn errno(error: &io::Error, call: &str) -> (&'static str, &'static str) {
    match error.raw_os_error() {
        // "The directory name is invalid": a file was asked for its entries.
        Some(267) if call == "scandir" => ("ENOTDIR", "not a directory"),
        Some(2 | 3 | 15 | 123 | 126 | 161 | 203 | 267 | 4392) => {
            ("ENOENT", "no such file or directory")
        }
        Some(5 | 1314) => ("EPERM", "operation not permitted"),
        Some(80 | 183) => EEXIST,
        Some(145) => ("ENOTEMPTY", "directory not empty"),
        Some(17) => ("EXDEV", "cross-device link not permitted"),
        Some(32 | 33) => ("EBUSY", "resource busy or locked"),
        Some(740 | 998 | 1920) => ("EACCES", "permission denied"),
        Some(4) => ("EMFILE", "too many open files"),
        Some(13 | 87 | 1464) => ("EINVAL", "invalid argument"),
        Some(1921) => ("ELOOP", "too many symbolic links encountered"),
        Some(111 | 206) => ("ENAMETOOLONG", "name too long"),
        Some(1) => ("EISDIR", "illegal operation on a directory"),
        Some(6) => ("EBADF", "bad file descriptor"),
        Some(8 | 14) => ("ENOMEM", "not enough memory"),
        _ => ("UNKNOWN", "unknown error"),
    }
}
