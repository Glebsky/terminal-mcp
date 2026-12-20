//! SPEC-021-rooms-2 FR-3: where the rooms are kept between runs of the server. One file per room and
//! a small index with the latest room number given, each written whole to a temporary file and renamed over
//! the old one, in `%LOCALAPPDATA%\MCP Terminal Data\rooms` beside the tokens and the history. The
//! rooms reach it only through [`Store`], so the file can later become something else. Nothing
//! secret is ever given to it: codes of invitations and secrets of tokens stay in memory.
use serde_json::{Value, json};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const INDEX: &str = "index.json";

/// `%LOCALAPPDATA%\MCP Terminal Data\rooms`.
pub fn default_dir() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA").filter(|d| !d.is_empty())?;
    Some(Path::new(&base).join("MCP Terminal Data").join("rooms"))
}

fn room_file(room: u64) -> String {
    format!("room-{room}.json")
}

/// What an earlier run kept: the rooms by number, the latest room number given, and how many kept
/// files could not be read (they are left where they are).
#[derive(Default)]
pub struct Loaded {
    pub rooms: Vec<(u64, Value)>,
    pub last_room: u64,
    pub unreadable: usize,
}

/// Where the state of the rooms is kept.
pub trait Store: Send + Sync {
    /// Everything kept by an earlier run.
    fn load(&self) -> Loaded;
    /// Keeps one room, replacing what was kept of it, whole or not at all.
    fn save(&self, room: u64, state: &Value) -> io::Result<()>;
    /// Forgets one room; a room that was never kept is forgotten already.
    fn remove(&self, room: u64) -> io::Result<()>;
    /// Keeps the latest room number given, so that a number is never given twice.
    fn save_last(&self, last_room: u64) -> io::Result<()>;
}

/// A folder of files; without a folder nothing can be kept and every write fails.
pub struct Folder {
    dir: Option<PathBuf>,
}

impl Folder {
    pub fn new(dir: Option<PathBuf>) -> Self {
        Self { dir }
    }
    fn dir(&self) -> io::Result<&Path> {
        self.dir
            .as_deref()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no folder for the rooms"))
    }
    /// The whole value to a temporary file, then renamed over the old one.
    fn write(&self, name: &str, value: &Value) -> io::Result<()> {
        let dir = self.dir()?;
        fs::create_dir_all(dir)?;
        let temporary = dir.join(format!("{name}.tmp"));
        fs::write(&temporary, value.to_string())?;
        fs::rename(&temporary, dir.join(name)).inspect_err(|_| {
            let _ = fs::remove_file(&temporary);
        })
    }
}

fn read(path: &Path) -> Option<Value> {
    fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
}

impl Store for Folder {
    fn load(&self) -> Loaded {
        let mut loaded = Loaded::default();
        let Some(entries) = self.dir().ok().and_then(|dir| fs::read_dir(dir).ok()) else {
            return loaded;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == INDEX {
                match read(&entry.path()).and_then(|index| index["last_room"].as_u64()) {
                    Some(last) => loaded.last_room = loaded.last_room.max(last),
                    None => loaded.unreadable += 1,
                }
                continue;
            }
            // Anything else, a temporary file of an interrupted write included, is not a room.
            let Some(number) = name
                .strip_prefix("room-")
                .and_then(|rest| rest.strip_suffix(".json"))
                .and_then(|digits| digits.parse::<u64>().ok())
            else {
                continue;
            };
            match read(&entry.path()) {
                Some(state) => loaded.rooms.push((number, state)),
                None => loaded.unreadable += 1,
            }
        }
        loaded.rooms.sort_by_key(|(number, _)| *number);
        loaded
    }
    fn save(&self, room: u64, state: &Value) -> io::Result<()> {
        self.write(&room_file(room), state)
    }
    fn remove(&self, room: u64) -> io::Result<()> {
        // Without a folder nothing was ever kept, so there is nothing to forget.
        let Ok(dir) = self.dir() else {
            return Ok(());
        };
        match fs::remove_file(dir.join(room_file(room))) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            other => other,
        }
    }
    fn save_last(&self, last_room: u64) -> io::Result<()> {
        self.write(INDEX, &json!({ "version": 1, "last_room": last_room }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("mcp-room-store-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn rooms_and_the_latest_number_come_back_and_a_removed_room_does_not() {
        let dir = folder("back");
        let store = Folder::new(Some(dir.clone()));
        store.save(1, &json!({ "room": 1 })).unwrap();
        store.save(2, &json!({ "room": 2 })).unwrap();
        store.save(2, &json!({ "room": 2, "again": true })).unwrap();
        store.save_last(3).unwrap();
        store.remove(1).unwrap();
        store.remove(1).unwrap();
        // Left by an interrupted write: never taken for a room.
        fs::write(dir.join("room-4.json.tmp"), "{").unwrap();
        fs::write(dir.join("room-5.json"), "not json").unwrap();
        let loaded = store.load();
        assert_eq!(loaded.rooms, vec![(2, json!({ "room": 2, "again": true }))]);
        assert_eq!(loaded.last_room, 3);
        assert_eq!(loaded.unreadable, 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn without_a_folder_nothing_is_kept_and_nothing_breaks() {
        let store = Folder::new(None);
        assert!(store.save(1, &json!({})).is_err());
        assert!(store.save_last(2).is_err());
        assert!(store.remove(1).is_ok());
        assert!(store.load().rooms.is_empty());
    }
}
