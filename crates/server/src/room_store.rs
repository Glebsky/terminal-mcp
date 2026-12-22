//! SPEC-021-rooms-2 FR-3: where the rooms are kept between runs of the server. The rooms reach it
//! only through [`Store`]: [`Folder`] keeps one file per room and a small index with the latest room
//! number given in `%LOCALAPPDATA%\MCP Terminal Data\rooms`, beside the tokens and the history,
//! each written whole to a temporary file and renamed over the old one; [`Memory`] keeps the same in
//! memory. Nothing secret is ever given to a store: codes of invitations and secrets of tokens stay
//! with the rooms.
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const INDEX: &str = "index.json";
/// SPEC-021-rooms-3 FR-6: the hashes of the codes of room:open, in a file of their own beside the folder of the rooms.
const INVITES: &str = "room-invites.json";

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
    pub invites: Option<Value>,
    pub unreadable: usize,
}

/// Where the state of the rooms is kept.
pub trait Store: Send + Sync {
    /// Everything kept by an earlier run.
    fn load(&self) -> Loaded;
    /// Keeps one room, replacing what was kept of it, whole or not at all.
    fn save(&self, room: u64, state: &Value) -> io::Result<()>;
    /// Forgets one room, with every copy of it; a room that was never kept is forgotten already.
    /// On an error the last whole copy stays where it was.
    fn remove(&self, room: u64) -> io::Result<()>;
    /// Keeps the latest room number given, so that a number is never given twice.
    fn save_last(&self, last_room: u64) -> io::Result<()>;
    /// Keeps the hashes of the codes that outlive a restart, whole or not at all.
    fn save_invites(&self, state: &Value) -> io::Result<()>;
}

/// One store shared, as a test shares one between two runs of the rooms.
impl<T: Store + ?Sized> Store for Arc<T> {
    fn load(&self) -> Loaded {
        (**self).load()
    }
    fn save(&self, room: u64, state: &Value) -> io::Result<()> {
        (**self).save(room, state)
    }
    fn remove(&self, room: u64) -> io::Result<()> {
        (**self).remove(room)
    }
    fn save_last(&self, last_room: u64) -> io::Result<()> {
        (**self).save_last(last_room)
    }
    fn save_invites(&self, state: &Value) -> io::Result<()> {
        (**self).save_invites(state)
    }
}

/// The rooms kept in memory only, gone with the process: what any other keeper has to do, and the
/// store of the tests.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Default)]
pub struct Memory {
    kept: Mutex<(BTreeMap<u64, Value>, u64)>,
    invites: Mutex<Option<Value>>,
}

#[cfg_attr(not(test), allow(dead_code))]
impl Memory {
    fn kept(&self) -> std::sync::MutexGuard<'_, (BTreeMap<u64, Value>, u64)> {
        self.kept.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Store for Memory {
    fn load(&self) -> Loaded {
        let kept = self.kept();
        Loaded {
            rooms: kept
                .0
                .iter()
                .map(|(room, state)| (*room, state.clone()))
                .collect(),
            last_room: kept.1,
            unreadable: 0,
            invites: self
                .invites
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone(),
        }
    }
    fn save(&self, room: u64, state: &Value) -> io::Result<()> {
        self.kept().0.insert(room, state.clone());
        Ok(())
    }
    fn remove(&self, room: u64) -> io::Result<()> {
        self.kept().0.remove(&room);
        Ok(())
    }
    fn save_last(&self, last_room: u64) -> io::Result<()> {
        self.kept().1 = last_room;
        Ok(())
    }
    fn save_invites(&self, state: &Value) -> io::Result<()> {
        *self.invites.lock().unwrap_or_else(|e| e.into_inner()) = Some(state.clone());
        Ok(())
    }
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
    /// The whole value to a temporary file, then renamed over the old one. A temporary file that is
    /// not renamed is taken away again: it may hold a room.
    fn write(&self, name: &str, value: &Value) -> io::Result<()> {
        Self::write_in(self.dir()?, name, value)
    }
    /// The folder that holds the folder of the rooms: the hashes of the codes are kept there, not among the rooms.
    fn invites_dir(&self) -> io::Result<PathBuf> {
        let dir = self.dir()?;
        Ok(dir.parent().unwrap_or(dir).to_path_buf())
    }
    fn write_in(dir: &Path, name: &str, value: &Value) -> io::Result<()> {
        fs::create_dir_all(dir)?;
        let temporary = dir.join(format!("{name}.tmp"));
        fs::write(&temporary, value.to_string())
            .and_then(|()| fs::rename(&temporary, dir.join(name)))
            .inspect_err(|_| {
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
        loaded.invites = self
            .invites_dir()
            .ok()
            .and_then(|dir| read(&dir.join(INVITES)));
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
        // First the temporary file an interrupted write may have left, then the room itself: when
        // either will not go, the last whole copy of the room is still where it was.
        for name in [format!("{}.tmp", room_file(room)), room_file(room)] {
            match fs::remove_file(dir.join(name)) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
        }
        Ok(())
    }
    fn save_last(&self, last_room: u64) -> io::Result<()> {
        self.write(INDEX, &json!({ "version": 1, "last_room": last_room }))
    }
    fn save_invites(&self, state: &Value) -> io::Result<()> {
        Self::write_in(&self.invites_dir()?, INVITES, state)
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

    /// What both stores must do alike.
    fn keeps_and_forgets(store: &dyn Store) {
        store.save(1, &json!({ "room": 1 })).unwrap();
        store.save(2, &json!({ "room": 2 })).unwrap();
        store.save(2, &json!({ "room": 2, "again": true })).unwrap();
        store.save_last(3).unwrap();
        store.remove(1).unwrap();
        store.remove(1).unwrap();
        let loaded = store.load();
        assert_eq!(loaded.rooms, vec![(2, json!({ "room": 2, "again": true }))]);
        assert_eq!(loaded.last_room, 3);
    }

    #[test]
    fn memory_keeps_and_forgets_like_a_folder() {
        let memory = Arc::new(Memory::default());
        keeps_and_forgets(&memory);
        // A second run on the same memory finds what the first one kept.
        let again: Box<dyn Store> = Box::new(Arc::clone(&memory));
        assert_eq!(again.load().rooms.len(), 1);
        assert_eq!(again.load().unreadable, 0);
    }

    #[test]
    fn a_folder_keeps_and_forgets_and_skips_what_is_not_a_room() {
        let dir = folder("back");
        let store = Folder::new(Some(dir.clone()));
        keeps_and_forgets(&store);
        // Left by an interrupted write: never taken for a room; a broken room is counted.
        fs::write(dir.join("room-4.json.tmp"), "{").unwrap();
        fs::write(dir.join("room-5.json"), "not json").unwrap();
        let loaded = store.load();
        assert_eq!(loaded.rooms.len(), 1);
        assert_eq!(loaded.unreadable, 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn removing_a_room_takes_the_copy_an_interrupted_write_left_and_spares_its_neighbour() {
        let dir = folder("interrupted");
        let store = Folder::new(Some(dir.clone()));
        store.save(1, &json!({ "room": 1 })).unwrap();
        store.save(2, &json!({ "room": 2 })).unwrap();
        // A write of room 1 that never came to its rename, and one of the neighbour.
        fs::write(dir.join("room-1.json.tmp"), r#"{"room":1,"newer":true}"#).unwrap();
        fs::write(dir.join("room-2.json.tmp"), r#"{"room":2,"newer":true}"#).unwrap();
        store.remove(1).unwrap();
        assert!(!dir.join("room-1.json").exists());
        assert!(!dir.join("room-1.json.tmp").exists());
        assert!(dir.join("room-2.json").exists());
        assert!(dir.join("room-2.json.tmp").exists());
        assert_eq!(store.load().rooms, vec![(2, json!({ "room": 2 }))]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_write_that_fails_leaves_no_temporary_file_and_the_old_copy_whole() {
        let dir = folder("failed");
        let store = Folder::new(Some(dir.clone()));
        store.save(3, &json!({ "room": 3 })).unwrap();
        // The rename cannot replace a folder: the write fails after the temporary file was made.
        fs::create_dir_all(dir.join("room-4.json")).unwrap();
        assert!(store.save(4, &json!({ "room": 4 })).is_err());
        assert!(!dir.join("room-4.json.tmp").exists());
        assert_eq!(store.load().rooms, vec![(3, json!({ "room": 3 }))]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(windows)]
    fn a_write_that_fails_keeps_the_last_whole_copy_of_the_same_room() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = folder("held");
        let store = Folder::new(Some(dir.clone()));
        store.save(3, &json!({ "room": 3, "version": 1 })).unwrap();
        // Held open without leave to delete (FILE_SHARE_READ only): the rename over it fails after
        // the temporary file was made.
        let held = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(dir.join("room-3.json"))
            .unwrap();
        assert!(store.save(3, &json!({ "room": 3, "version": 2 })).is_err());
        assert!(!dir.join("room-3.json.tmp").exists());
        drop(held);
        assert_eq!(
            store.load().rooms,
            vec![(3, json!({ "room": 3, "version": 1 }))]
        );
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
