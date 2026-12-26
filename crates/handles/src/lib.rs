//! What Windows says about a file or a directory that is already open.
//!
//! A path names whatever is under it at the moment it is asked. An open handle stays with what was
//! opened, wherever that is moved and whatever takes over its name. The file tools judge a handle and
//! then read from the same handle, so nothing can be put in its place between the two.
//!
//! A change is made the same way. A name is made under an open folder, and an open object is renamed
//! or removed itself, so a folder that was judged is the folder that is changed, whatever its name
//! leads to by then.
//!
//! This is the only crate of the workspace with `unsafe`: a few calls into Windows, each on a handle
//! borrowed from a live `File` and on a buffer that lives for the call. What Windows wrote into a
//! buffer is read by ordinary checked code, which is tested without Windows.
#![deny(unsafe_op_in_unsafe_fn)]
#![deny(clippy::undocumented_unsafe_blocks)]
#![cfg_attr(not(windows), allow(dead_code))]

pub mod credential;
pub mod job;
pub mod secret;

use std::{
    ffi::{OsStr, OsString},
    fs::File,
    io,
    path::PathBuf,
};

/// One entry of a directory as the directory records it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: OsString,
    /// The Windows attributes of the entry itself: a link is not followed.
    pub attributes: u32,
}

/// Where the open file or directory physically is, in the form `fs::canonicalize` gives a path.
pub fn location(file: &File) -> io::Result<PathBuf> {
    sys::location(file)
}

/// The entries of an open directory in the order Windows returns them, without `.` and `..`.
/// Something that is not a directory answers what `fs::read_dir` answers for it (error 267).
pub fn entries(directory: &File) -> io::Result<Vec<Entry>> {
    sys::entries(directory)
}

/// Where an open link leads, as it is written in the link. The link itself must be open, not what it
/// leads to. An absolute target comes in the literal form (`\\?\C:\dir`), which `fs::read_link`
/// shortens when it can.
pub fn link_target(link: &File) -> io::Result<PathBuf> {
    sys::link_target(link)
}

/// What is done about a name under an open folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Existing {
    /// What is under the name is opened. Nothing is made.
    Open,
    /// The name is made. A name that is taken is an error (183), whatever has it.
    Create,
    /// What is under the name is opened, and where there is nothing, the name is made.
    OpenOrCreate,
}

/// What the name is to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    File,
    Directory,
    /// Whatever is there. Nothing can be made without saying what.
    Either,
}

/// How `open_in` opens a name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Request {
    /// The rights of the new handle, as Windows counts them. The rights to wait for it and to read
    /// its attributes are added, as Win32 adds them to every handle it opens.
    pub access: u32,
    /// What others may do with the object while the handle is open.
    pub share: u32,
    pub existing: Existing,
    pub kind: Kind,
}

/// Open or make `name` in an open folder. The name is one name of that folder and not a path. A link
/// under the name is opened itself and is never followed. Win32 has no say in the name: `NUL` and a
/// name that ends with a dot are plain names here.
pub fn open_in(directory: &File, name: &OsStr, request: Request) -> io::Result<File> {
    if request.kind == Kind::Either && request.existing != Existing::Open {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    sys::open_in(directory, &component(name)?, request)
}

/// Give an open file or folder the name `name` in an open folder, which may be the one it is in. The
/// handle needs the right to delete (0x10000). A name that is taken is an error (183) unless
/// `replace` is set, and a read-only file is not replaced (5).
pub fn rename_into(object: &File, directory: &File, name: &OsStr, replace: bool) -> io::Result<()> {
    sys::rename_into(object, directory, &component(name)?, replace)
}

/// Remove an open file, an open empty folder or an open link itself. The handle needs the right to
/// delete (0x10000). The name is free when this handle is closed, whoever else has the object open,
/// and a read-only file is removed too.
pub fn remove(object: &File) -> io::Result<()> {
    sys::remove(object)
}

/// The longest name Windows takes in one piece, in UTF-16 units.
const LONGEST_NAME: usize = 32_767;

#[cfg(windows)]
fn units(name: &OsStr) -> Vec<u16> {
    std::os::windows::ffi::OsStrExt::encode_wide(name).collect()
}
#[cfg(not(windows))]
fn units(name: &OsStr) -> Vec<u16> {
    name.to_string_lossy().encode_utf16().collect()
}

/// `name` in UTF-16 when it is one name of a folder: not empty, not `.` or `..`, with no separator
/// and no end mark in it.
fn component(name: &OsStr) -> io::Result<Vec<u16>> {
    let name = units(name);
    let dots = name == [46] || name == [46, 46];
    let apart = name.iter().any(|unit| [0, 47, 92].contains(unit));
    if name.is_empty() || dots || apart || name.len() > LONGEST_NAME {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(name)
}

// The request to rename (FILE_RENAME_INFORMATION): where its fields are.
const RENAME_REPLACE: usize = 0;
const RENAME_FOLDER: usize = 8;
const RENAME_NAME_BYTES: usize = 16;
const RENAME_NAME: usize = 20;

/// The request to give an object the name `name` under the folder whose handle is the number `folder`.
fn rename_request(folder: u64, name: &[u16], replace: bool) -> Vec<u8> {
    let mut bytes = vec![0u8; RENAME_NAME];
    bytes[RENAME_REPLACE] = u8::from(replace);
    bytes[RENAME_FOLDER..RENAME_NAME_BYTES].copy_from_slice(&folder.to_le_bytes());
    let length = u32::try_from(name.len() * 2).unwrap_or(u32::MAX);
    bytes[RENAME_NAME_BYTES..RENAME_NAME].copy_from_slice(&length.to_le_bytes());
    bytes.extend(name.iter().flat_map(|unit| unit.to_le_bytes()));
    bytes
}

// One record of a directory listing (FILE_ID_BOTH_DIR_INFO): where its fields are.
const NEXT: usize = 0;
const ATTRIBUTES: usize = 56;
const NAME_BYTES: usize = 60;
const NAME: usize = 104;
// The two kinds of link whose record (REPARSE_DATA_BUFFER) holds a path.
const SYMLINK: u32 = 0xA000_000C;
const MOUNT_POINT: u32 = 0xA000_0003;

fn misfit() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "a record from Windows does not fit its buffer",
    )
}

/// The `N` bytes at `at`.
fn field<const N: usize>(bytes: &[u8], at: usize) -> io::Result<[u8; N]> {
    let end = at.checked_add(N).ok_or_else(misfit)?;
    let raw = bytes.get(at..end).ok_or_else(misfit)?;
    raw.try_into().map_err(|_| misfit())
}

fn dword(bytes: &[u8], at: usize) -> io::Result<u32> {
    Ok(u32::from_le_bytes(field(bytes, at)?))
}

fn word(bytes: &[u8], at: usize) -> io::Result<usize> {
    Ok(usize::from(u16::from_le_bytes(field(bytes, at)?)))
}

/// UTF-16 text of `length` bytes at `at`.
fn wide(bytes: &[u8], at: usize, length: usize) -> io::Result<Vec<u16>> {
    let end = at.checked_add(length).ok_or_else(misfit)?;
    let raw = bytes.get(at..end).ok_or_else(misfit)?;
    if !length.is_multiple_of(2) {
        return Err(misfit());
    }
    let units = raw.as_chunks::<2>().0.iter();
    Ok(units.map(|unit| u16::from_le_bytes(*unit)).collect())
}

/// The names, in UTF-16, and the attributes of the records that one call left in `bytes`.
fn records(bytes: &[u8]) -> io::Result<Vec<(Vec<u16>, u32)>> {
    let mut found = Vec::new();
    let mut at = 0usize;
    loop {
        let start = |field: usize| at.checked_add(field).ok_or_else(misfit);
        let next = dword(bytes, start(NEXT)?)? as usize;
        let attributes = dword(bytes, start(ATTRIBUTES)?)?;
        let length = dword(bytes, start(NAME_BYTES)?)? as usize;
        // A record ends before the next one starts, and the next one starts further on.
        if next != 0 && (next < NAME || length > next - NAME) {
            return Err(misfit());
        }
        found.push((wide(bytes, start(NAME)?, length)?, attributes));
        if next == 0 {
            return Ok(found);
        }
        at = start(next)?;
    }
}

/// The path written in the record of a link, in UTF-16.
fn target(bytes: &[u8]) -> io::Result<Vec<u16>> {
    // Both kinds begin alike: the tag, two lengths, then where the path is among the names that follow.
    let (names, relative) = match dword(bytes, 0)? {
        SYMLINK => (20, dword(bytes, 16)? & 1 != 0),
        MOUNT_POINT => (16, false),
        _ => return Err(io::Error::other("not a link to a file or a directory")),
    };
    let mut path = wide(bytes, names + word(bytes, 8)?, word(bytes, 10)?)?;
    // An absolute target starts with `\??\`, a prefix of Windows itself. It is shown as `\\?\`.
    if !relative && path.starts_with(&[92, 63, 63, 92]) {
        path[1] = 92;
    }
    Ok(path)
}

#[cfg(windows)]
mod sys {
    use super::{Entry, Existing, Kind, Request, records, rename_request, target};
    use std::{
        ffi::OsString,
        fs::File,
        io,
        os::windows::{
            ffi::OsStringExt,
            fs::MetadataExt,
            io::{AsRawHandle, FromRawHandle},
        },
        path::PathBuf,
        ptr,
    };
    use windows_sys::Wdk::{
        Foundation::OBJECT_ATTRIBUTES,
        Storage::FileSystem::{
            FILE_CREATE, FILE_DIRECTORY_FILE, FILE_DISPOSITION_DELETE,
            FILE_DISPOSITION_IGNORE_READONLY_ATTRIBUTE, FILE_DISPOSITION_INFORMATION_EX,
            FILE_DISPOSITION_POSIX_SEMANTICS, FILE_INFORMATION_CLASS, FILE_NON_DIRECTORY_FILE,
            FILE_OPEN, FILE_OPEN_FOR_BACKUP_INTENT, FILE_OPEN_IF, FILE_OPEN_REPARSE_POINT,
            FILE_RENAME_INFORMATION, FILE_SYNCHRONOUS_IO_NONALERT, FileDispositionInformationEx,
            FileRenameInformation, NtCreateFile, NtSetInformationFile,
        },
    };
    use windows_sys::Win32::{
        Foundation::{
            HANDLE, NTSTATUS, OBJ_CASE_INSENSITIVE, RtlNtStatusToDosError, UNICODE_STRING,
        },
        Storage::FileSystem::{
            FILE_ID_BOTH_DIR_INFO, FileIdBothDirectoryInfo, FileIdBothDirectoryRestartInfo,
            GetFileInformationByHandleEx, GetFinalPathNameByHandleW,
        },
        System::IO::{DeviceIoControl, IO_STATUS_BLOCK},
    };

    // The parser reads a record at the places where Windows puts its fields.
    const _: () = {
        use std::mem::offset_of;
        assert!(offset_of!(FILE_ID_BOTH_DIR_INFO, NextEntryOffset) == super::NEXT);
        assert!(offset_of!(FILE_ID_BOTH_DIR_INFO, FileAttributes) == super::ATTRIBUTES);
        assert!(offset_of!(FILE_ID_BOTH_DIR_INFO, FileNameLength) == super::NAME_BYTES);
        assert!(offset_of!(FILE_ID_BOTH_DIR_INFO, FileName) == super::NAME);
    };

    // The request to rename is built at the places where Windows reads its fields.
    const _: () = {
        use std::mem::offset_of;
        assert!(offset_of!(FILE_RENAME_INFORMATION, Anonymous) == super::RENAME_REPLACE);
        assert!(offset_of!(FILE_RENAME_INFORMATION, RootDirectory) == super::RENAME_FOLDER);
        assert!(offset_of!(FILE_RENAME_INFORMATION, FileNameLength) == super::RENAME_NAME_BYTES);
        assert!(offset_of!(FILE_RENAME_INFORMATION, FileName) == super::RENAME_NAME);
        assert!(size_of::<FILE_DISPOSITION_INFORMATION_EX>() == size_of::<u32>());
    };

    const NORMAL: u32 = 0x80;
    const SYNCHRONIZE: u32 = 0x0010_0000;
    const READ_ATTRIBUTES: u32 = 0x80;
    const DIRECTORY: u32 = 0x10;
    const FILE_NOT_FOUND: i32 = 2;
    const NO_MORE_FILES: i32 = 18;
    const NOT_A_DIRECTORY: i32 = 267;
    const FSCTL_GET_REPARSE_POINT: u32 = 0x0009_00A8;
    /// The longest path Windows knows, in UTF-16 units, with room to spare.
    const LONGEST: usize = 1 << 16;

    fn handle(file: &File) -> HANDLE {
        file.as_raw_handle().cast()
    }

    /// Room for what Windows writes, aligned for its records.
    struct Space(Vec<u64>);
    impl Space {
        fn new(bytes: usize) -> Self {
            Self(vec![0; bytes / 8])
        }
        /// Room that holds `bytes`, filled up with zeros to whole words.
        fn holding(bytes: &[u8]) -> Self {
            let words = bytes.chunks(8).map(|part| {
                let mut word = [0u8; 8];
                word[..part.len()].copy_from_slice(part);
                u64::from_ne_bytes(word)
            });
            Self(words.collect())
        }
        fn len(&self) -> u32 {
            u32::try_from(self.0.len() * 8).unwrap_or(u32::MAX)
        }
        /// What it holds, byte by byte as it is in memory.
        fn bytes(&self) -> Vec<u8> {
            self.0.iter().flat_map(|word| word.to_ne_bytes()).collect()
        }
    }

    pub fn location(file: &File) -> io::Result<PathBuf> {
        let mut text = vec![0u16; 512];
        loop {
            let room = u32::try_from(text.len()).unwrap_or(u32::MAX);
            // SAFETY: the handle is borrowed from `file`, which is alive for the whole call, and
            // Windows writes at most `room` units into `text`, which has that many.
            let length =
                unsafe { GetFinalPathNameByHandleW(handle(file), text.as_mut_ptr(), room, 0) };
            let length = length as usize;
            if length == 0 {
                return Err(io::Error::last_os_error());
            }
            if length < text.len() {
                text.truncate(length);
                return Ok(PathBuf::from(OsString::from_wide(&text)));
            }
            // Too little room: `length` is what the path needs, with its end mark.
            if length > LONGEST {
                return Err(io::Error::from(io::ErrorKind::InvalidData));
            }
            text = vec![0; length + 1];
        }
    }

    pub fn entries(directory: &File) -> io::Result<Vec<Entry>> {
        if directory.metadata()?.file_attributes() & DIRECTORY == 0 {
            return Err(io::Error::from_raw_os_error(NOT_A_DIRECTORY));
        }
        let mut space = Space::new(64 * 1024);
        let mut found = Vec::new();
        let mut class = FileIdBothDirectoryRestartInfo;
        loop {
            // SAFETY: the handle is borrowed from `directory`, which is alive for the whole call, and
            // Windows writes at most `space.len()` bytes into `space`, which has that many and is
            // aligned for the records.
            let done = unsafe {
                GetFileInformationByHandleEx(
                    handle(directory),
                    class,
                    space.0.as_mut_ptr().cast(),
                    space.len(),
                )
            };
            if done == 0 {
                let error = io::Error::last_os_error();
                return match error.raw_os_error() {
                    Some(NO_MORE_FILES) => Ok(found),
                    // The root of an empty volume has not even `.`: the first call finds nothing.
                    Some(FILE_NOT_FOUND) if class == FileIdBothDirectoryRestartInfo => Ok(found),
                    _ => Err(error),
                };
            }
            for (name, attributes) in records(&space.bytes())? {
                if name != [46] && name != [46, 46] {
                    let name = OsString::from_wide(&name);
                    found.push(Entry { name, attributes });
                }
            }
            class = FileIdBothDirectoryInfo;
        }
    }

    pub fn link_target(link: &File) -> io::Result<PathBuf> {
        let mut space = Space::new(16 * 1024); // The most the record of a link takes.
        let mut wrote = 0u32;
        // SAFETY: the handle is borrowed from `link`, which is alive for the whole call; nothing is
        // passed in; Windows writes at most `space.len()` bytes into `space`, which has that many,
        // and their number into `wrote`; the call is not overlapped, so it is over when it returns.
        let done = unsafe {
            DeviceIoControl(
                handle(link),
                FSCTL_GET_REPARSE_POINT,
                ptr::null(),
                0,
                space.0.as_mut_ptr().cast(),
                space.len(),
                &mut wrote,
                ptr::null_mut(),
            )
        };
        if done == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut bytes = space.bytes();
        bytes.truncate(wrote as usize);
        Ok(PathBuf::from(OsString::from_wide(&target(&bytes)?)))
    }

    /// What Windows refused with `status`, as an error of the calls that `std` makes.
    fn refusal(status: NTSTATUS) -> io::Error {
        // SAFETY: the call takes a number and gives a number.
        let code = unsafe { RtlNtStatusToDosError(status) };
        io::Error::from_raw_os_error(i32::try_from(code).unwrap_or(i32::MAX))
    }

    pub fn open_in(directory: &File, name: &[u16], request: Request) -> io::Result<File> {
        let disposition = match request.existing {
            Existing::Open => FILE_OPEN,
            Existing::Create => FILE_CREATE,
            Existing::OpenOrCreate => FILE_OPEN_IF,
        };
        let kind = match request.kind {
            Kind::File => FILE_NON_DIRECTORY_FILE,
            Kind::Directory => FILE_DIRECTORY_FILE,
            Kind::Either => 0,
        };
        // The handle serves one call at a time, as a `File` expects; a folder can be opened; a link
        // is opened itself.
        let options = kind
            | FILE_SYNCHRONOUS_IO_NONALERT
            | FILE_OPEN_FOR_BACKUP_INTENT
            | FILE_OPEN_REPARSE_POINT;
        let bytes = u16::try_from(name.len() * 2)
            .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
        let text = UNICODE_STRING {
            Length: bytes,
            MaximumLength: bytes,
            Buffer: name.as_ptr().cast_mut(),
        };
        let attributes = OBJECT_ATTRIBUTES {
            Length: u32::try_from(size_of::<OBJECT_ATTRIBUTES>()).unwrap_or(0),
            RootDirectory: handle(directory),
            ObjectName: &text,
            Attributes: OBJ_CASE_INSENSITIVE,
            SecurityDescriptor: ptr::null(),
            SecurityQualityOfService: ptr::null(),
        };
        let mut made: HANDLE = ptr::null_mut();
        let mut block = IO_STATUS_BLOCK::default();
        // SAFETY: the handle of the folder is borrowed from `directory`, which is alive for the whole
        // call; `attributes` points to `text`, and `text` to the `bytes` bytes of `name`, which Windows
        // only reads, and all three live until the call returns; Windows writes the new handle into
        // `made` and the outcome into `block`; nothing else is passed. The handle is asked to be
        // synchronous, so the call is over when it returns.
        let status = unsafe {
            NtCreateFile(
                &mut made,
                request.access | SYNCHRONIZE | READ_ATTRIBUTES,
                &attributes,
                &mut block,
                ptr::null(),
                NORMAL,
                request.share,
                disposition,
                options,
                ptr::null(),
                0,
            )
        };
        if status < 0 {
            return Err(refusal(status));
        }
        // SAFETY: Windows made this handle in the call above and gave it to nobody else, so the
        // `File` is its only owner and closes it once.
        Ok(unsafe { File::from_raw_handle(made.cast()) })
    }

    pub fn rename_into(
        object: &File,
        directory: &File,
        name: &[u16],
        replace: bool,
    ) -> io::Result<()> {
        let folder = handle(directory) as usize as u64;
        set(
            object,
            &Space::holding(&rename_request(folder, name, replace)),
            FileRenameInformation,
        )
    }

    pub fn remove(object: &File) -> io::Result<()> {
        // The name goes with this handle and waits for no other, and the mark of a read-only file
        // does not keep the file.
        let flags = FILE_DISPOSITION_DELETE
            | FILE_DISPOSITION_POSIX_SEMANTICS
            | FILE_DISPOSITION_IGNORE_READONLY_ATTRIBUTE;
        set(
            object,
            &Space::holding(&flags.to_le_bytes()),
            FileDispositionInformationEx,
        )
    }

    /// Hand Windows a request about an open object.
    fn set(object: &File, request: &Space, class: FILE_INFORMATION_CLASS) -> io::Result<()> {
        let mut block = IO_STATUS_BLOCK::default();
        // SAFETY: the handle is borrowed from `object`, which is alive for the whole call; Windows
        // reads at most `request.len()` bytes of `request`, which has that many and is aligned for
        // the record; a handle that the record names is borrowed from a `File` that the caller holds
        // until this returns; Windows writes the outcome into `block`, and this call waits for the
        // outcome itself, however the handle was opened.
        let status = unsafe {
            NtSetInformationFile(
                handle(object),
                &mut block,
                request.0.as_ptr().cast(),
                request.len(),
                class,
            )
        };
        if status < 0 {
            return Err(refusal(status));
        }
        Ok(())
    }
}

#[cfg(not(windows))]
mod sys {
    use super::{Entry, Request};
    use std::{fs::File, io, path::PathBuf};

    /// Only Windows is asked. Elsewhere nothing is known about a handle, and the caller refuses.
    fn unknown<T>() -> io::Result<T> {
        Err(io::ErrorKind::Unsupported.into())
    }
    pub fn location(_: &File) -> io::Result<PathBuf> {
        unknown()
    }
    pub fn entries(_: &File) -> io::Result<Vec<Entry>> {
        unknown()
    }
    pub fn open_in(_: &File, _: &[u16], _: Request) -> io::Result<File> {
        unknown()
    }
    pub fn rename_into(_: &File, _: &File, _: &[u16], _: bool) -> io::Result<()> {
        unknown()
    }
    pub fn remove(_: &File) -> io::Result<()> {
        unknown()
    }
    pub fn link_target(_: &File) -> io::Result<PathBuf> {
        unknown()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Records one after another as Windows lays them out, each padded to 8 bytes.
    fn chain(listed: &[(&str, u32)]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for (i, (name, attributes)) in listed.iter().enumerate() {
            let units: Vec<u16> = name.encode_utf16().collect();
            let mut one = vec![0u8; NAME];
            one[ATTRIBUTES..ATTRIBUTES + 4].copy_from_slice(&attributes.to_le_bytes());
            one[NAME_BYTES..NAME_BYTES + 4]
                .copy_from_slice(&((units.len() * 2) as u32).to_le_bytes());
            one.extend(units.iter().flat_map(|unit| unit.to_le_bytes()));
            one.resize(one.len().next_multiple_of(8), 0);
            if i + 1 < listed.len() {
                let next = one.len() as u32;
                one[NEXT..NEXT + 4].copy_from_slice(&next.to_le_bytes());
            }
            bytes.extend(one);
        }
        bytes
    }
    fn read(bytes: &[u8]) -> Vec<(String, u32)> {
        let found = records(bytes).unwrap().into_iter();
        found
            .map(|(name, attributes)| (String::from_utf16(&name).unwrap(), attributes))
            .collect()
    }

    #[test]
    fn the_records_of_a_listing_are_read_one_after_another() {
        let listed = [
            (".", 0x10),
            ("ёж \u{1f600}.txt", 0x20),
            ("link", 0x410),
            ("", 0),
        ];
        let bytes = chain(&listed);
        let expected: Vec<_> = listed
            .iter()
            .map(|(name, attributes)| (name.to_string(), *attributes))
            .collect();
        assert_eq!(read(&bytes), expected);
        // What lies behind the last record is not looked at.
        let mut longer = bytes.clone();
        longer.extend([0xff; 64]);
        assert_eq!(read(&longer), expected);
    }

    #[test]
    fn a_record_that_does_not_fit_is_an_error_and_never_a_read_elsewhere() {
        // The first record takes 120 bytes: 104, a name of 10 and the padding.
        let good = chain(&[("first", 0x20), ("second", 0x20)]);
        assert_eq!(read(&good).len(), 2);
        for cut in [0, 3, 50, NAME + 9, 120 + 59, 120 + NAME + 11] {
            assert!(records(&good[..cut]).is_err(), "cut at {cut}");
        }
        let with = |at: usize, value: u32| {
            let mut bytes = good.clone();
            bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
            records(&bytes)
        };
        // The next record is said to start outside, inside this one, or right here.
        assert!(with(NEXT, 10_000).is_err() && with(NEXT, 8).is_err() && with(NEXT, 104).is_err());
        // A name that is longer than its record, of half a unit, or of a size no buffer has.
        assert!(with(NAME_BYTES, 200).is_err() && with(NAME_BYTES, 9).is_err());
        assert!(with(120 + NAME_BYTES, u32::MAX - 1).is_err());
        assert_eq!(with(ATTRIBUTES, 7).unwrap()[0].1, 7);
    }

    /// The record of a link: the header, then the path Windows follows, its end mark and the path it shows.
    fn link(tag: u32, flags: Option<u32>, follows: &str, shows: &str) -> Vec<u8> {
        let bytes_of = |text: &str| -> Vec<u8> {
            text.encode_utf16()
                .flat_map(|unit| unit.to_le_bytes())
                .collect()
        };
        let (follows, shows) = (bytes_of(follows), bytes_of(shows));
        let mut bytes = Vec::new();
        bytes.extend(tag.to_le_bytes());
        bytes.extend([0u8; 4]);
        for part in [0, follows.len(), follows.len() + 2, shows.len()] {
            bytes.extend((part as u16).to_le_bytes());
        }
        bytes.extend(flags.into_iter().flat_map(|flags| flags.to_le_bytes()));
        bytes.extend(follows);
        bytes.extend([0, 0]);
        bytes.extend(shows);
        bytes
    }

    #[test]
    fn the_target_of_a_link_is_the_path_that_the_link_holds() {
        let text = |bytes: &[u8]| String::from_utf16(&target(bytes).unwrap()).unwrap();
        let junction = link(MOUNT_POINT, None, r"\??\C:\dir\ёж", r"C:\dir\ёж");
        assert_eq!(text(&junction), r"\\?\C:\dir\ёж");
        let absolute = link(SYMLINK, Some(0), r"\??\C:\file.txt", r"C:\file.txt");
        assert_eq!(text(&absolute), r"\\?\C:\file.txt");
        assert_eq!(
            text(&link(SYMLINK, Some(1), r"..\file.txt", r"..\file.txt")),
            r"..\file.txt"
        );
        // A relative path is taken as it is, whatever it starts with.
        assert_eq!(text(&link(SYMLINK, Some(1), r"\??\x", "")), r"\??\x");
        // Another kind of link, a record that is cut short, a path of half a unit.
        assert!(target(&link(0x8000_0017, None, "x", "x")).is_err());
        assert!(
            target(&[]).is_err()
                && target(&absolute[..30]).is_err()
                && target(&junction[..16]).is_err()
        );
        let mut odd = junction.clone();
        odd[10] = 5;
        assert!(target(&odd).is_err());
    }

    #[test]
    fn one_name_of_a_folder_is_taken_and_a_path_is_not() {
        for name in [
            "a",
            "a.txt",
            "ёж \u{1f600}",
            "NUL",
            "dot.",
            " ",
            "...",
            "a:b",
        ] {
            let units: Vec<u16> = name.encode_utf16().collect();
            assert_eq!(component(OsStr::new(name)).unwrap(), units, "{name:?}");
        }
        for name in [
            "", ".", "..", "a/b", r"a\b", r"\", "/", r"..\a", "a\0", "\0",
        ] {
            assert!(component(OsStr::new(name)).is_err(), "{name:?}");
        }
        assert!(component(OsStr::new(&"x".repeat(LONGEST_NAME))).is_ok());
        assert!(component(OsStr::new(&"x".repeat(LONGEST_NAME + 1))).is_err());
    }

    #[test]
    fn the_request_to_rename_names_the_folder_and_the_new_name() {
        let name: Vec<u16> = "ёж.txt".encode_utf16().collect();
        let bytes = rename_request(0x1122_3344_5566_7788, &name, true);
        assert_eq!(bytes.len(), RENAME_NAME + 12);
        assert_eq!(bytes[..8], [1u8, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(bytes[8..16], 0x1122_3344_5566_7788u64.to_le_bytes());
        assert_eq!(bytes[16..20], 12u32.to_le_bytes());
        assert_eq!(wide(&bytes, RENAME_NAME, 12).unwrap(), name);
        assert_eq!(rename_request(0, &name, false)[..8], [0u8; 8]);
    }
}
