//! SPEC-022 FR-5, FR-16, FR-18: the grant of a worker. The owner gives it once for one worker: a
//! provider and a model, one concrete project folder, a level of access, a list of commands, the
//! browser or not, a limit of steps. A coordinator may only propose one. Nothing here reads a
//! disk or an environment: the places a folder must not be are given by the caller.
use std::collections::BTreeMap;

/// A room holds at most this many grants, and this many proposals that wait for the owner.
pub const GRANTS_MOST: usize = 8;
pub const PROPOSALS_MOST: usize = 8;
/// A grant lists at most this many commands, each at most this long.
pub const COMMANDS_MOST: usize = 32;
pub const COMMAND_LONGEST: usize = 200;

/// FR-18: what a worker may do in its folder. The order is the order of the levels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Access {
    Read,
    Write,
    Full,
}

impl Access {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "read" => Some(Self::Read),
            "write" => Some(Self::Write),
            "full" => Some(Self::Full),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
            Self::Full => "full",
        }
    }
    /// Files may be changed.
    pub fn writes(self) -> bool {
        self >= Self::Write
    }
    /// Commands of the list may be run.
    pub fn runs(self) -> bool {
        self == Self::Full
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    pub service: String,
    pub model: String,
    pub folder: String,
    pub access: Access,
    pub commands: Vec<String>,
    pub browser: bool,
    /// 0 is no limit (FR-3).
    pub steps: u64,
}

impl Grant {
    /// A provider and a model are named; the commands are few, short, and only with `full`.
    fn shaped(&self) -> bool {
        !self.service.trim().is_empty()
            && !self.model.trim().is_empty()
            && self.commands.len() <= COMMANDS_MOST
            && self
                .commands
                .iter()
                .all(|c| !c.trim().is_empty() && c.chars().count() <= COMMAND_LONGEST)
            && (self.commands.is_empty() || self.access.runs())
    }
}

/// FR-16: where a folder of a worker must not be.
#[derive(Debug, Clone, Default)]
pub struct Places {
    /// The profile of the user: itself, Desktop, Documents, Downloads and all of AppData.
    pub profile: Option<String>,
    /// Folders of the system, with all inside them.
    pub system: Vec<String>,
    /// The folder of the server and the folders of its data, with all inside them.
    pub server: Vec<String>,
}

/// A path as a drive and the names below it, in lower case; `None` when it is not an absolute
/// path of a drive or steps through `.` or `..`.
fn parts(path: &str) -> Option<Vec<String>> {
    let path = path.trim().replace('/', "\\").to_lowercase();
    if path.starts_with("\\\\") {
        return None;
    }
    let mut names = path.split('\\').filter(|name| !name.is_empty());
    let drive = names.next()?;
    let mut letters = drive.chars();
    let letter = letters.next()?;
    if !letter.is_ascii_alphabetic() || letters.next() != Some(':') || letters.next().is_some() {
        return None;
    }
    let mut out = vec![drive.to_owned()];
    for name in names {
        if name == "." || name == ".." {
            return None;
        }
        out.push(name.to_owned());
    }
    Some(out)
}

/// `inner` is `outer` or lies in it.
fn within(inner: &[String], outer: &[String]) -> bool {
    inner.len() >= outer.len() && inner[..outer.len()] == *outer
}

/// FR-16: `true` when `folder` is not a concrete project folder: not an absolute path of a
/// drive, the root of a drive, the profile or a folder above it, Desktop, Documents or Downloads
/// themselves, anything in or above AppData or a folder of the system, anything in a folder of
/// the server. A project inside Desktop or Documents is a project folder.
pub fn folder_denied(folder: &str, places: &Places) -> bool {
    let Some(folder) = parts(folder) else {
        return true;
    };
    if folder.len() == 1 {
        return true;
    }
    if let Some(profile) = places.profile.as_deref().and_then(parts) {
        let below = |name: &str| {
            let mut place = profile.clone();
            place.push(name.to_owned());
            place
        };
        if within(&profile, &folder)
            || ["desktop", "documents", "downloads"]
                .iter()
                .any(|name| within(&below(name), &folder))
            || within(&folder, &below("appdata"))
        {
            return true;
        }
    }
    if places
        .system
        .iter()
        .filter_map(|place| parts(place))
        .any(|place| within(&place, &folder) || within(&folder, &place))
    {
        return true;
    }
    places
        .server
        .iter()
        .filter_map(|place| parts(place))
        .any(|place| within(&folder, &place))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// Enough grants, or enough proposals, are held already.
    Full,
    /// No such proposal.
    Unknown,
    /// A confirmation asks for more than was proposed.
    Raise,
    /// The grant names no provider or model, or its commands are too many, too long, empty, or
    /// listed without `full`.
    Shape,
}

/// The grants of one room: what waits for the owner and what the owner gave. One row of numbers
/// serves both, so the number of a proposal is the number of its worker.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Grants {
    pub next: u64,
    pub proposed: BTreeMap<u64, Grant>,
    pub live: BTreeMap<u64, Grant>,
}

impl Grants {
    /// A coordinator asks; nothing is granted.
    pub fn propose(&mut self, grant: Grant) -> Result<u64, Refusal> {
        if !grant.shaped() {
            return Err(Refusal::Shape);
        }
        if self.proposed.len() >= PROPOSALS_MOST {
            return Err(Refusal::Full);
        }
        self.next += 1;
        self.proposed.insert(self.next, grant);
        Ok(self.next)
    }
    /// The owner gives a grant without a proposal.
    pub fn issue(&mut self, grant: Grant) -> Result<u64, Refusal> {
        if !grant.shaped() {
            return Err(Refusal::Shape);
        }
        if self.live.len() >= GRANTS_MOST {
            return Err(Refusal::Full);
        }
        self.next += 1;
        self.live.insert(self.next, grant);
        Ok(self.next)
    }
    /// The owner confirms a proposal, as proposed or at a lower level. Below `full` its commands
    /// are dropped. A refused confirmation leaves the proposal waiting.
    pub fn confirm(&mut self, id: u64, access: Option<Access>) -> Result<u64, Refusal> {
        let proposed = self.proposed.get(&id).ok_or(Refusal::Unknown)?;
        let access = access.unwrap_or(proposed.access);
        if access > proposed.access {
            return Err(Refusal::Raise);
        }
        if self.live.len() >= GRANTS_MOST {
            return Err(Refusal::Full);
        }
        let mut grant = self.proposed.remove(&id).ok_or(Refusal::Unknown)?;
        grant.access = access;
        if !access.runs() {
            grant.commands.clear();
        }
        self.live.insert(id, grant);
        Ok(id)
    }
    /// The owner says no to a proposal.
    pub fn decline(&mut self, id: u64) -> bool {
        self.proposed.remove(&id).is_some()
    }
    /// The owner takes a grant back, or its worker stopped.
    pub fn revoke(&mut self, worker: u64) -> bool {
        self.live.remove(&worker).is_some()
    }
}

#[cfg(test)]
#[path = "grant_tests.rs"]
mod tests;
