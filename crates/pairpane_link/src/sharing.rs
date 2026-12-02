//! What each paired device may reach on this computer, kept in `link-sharing.json` of the link's folder.
//!
//! It is a file of its own, not part of the device list: the device list is refused by a build that does not know its
//! layout, so a field added there would make an older build lose the list. Here, a file of a newer version is left as it
//! is: nothing is shared beyond the Inbox while it stands, and every change is refused with [`Error::SharingLocked`].
//! A file that cannot be read at all is moved aside (never deleted) and everything is back to the Inbox only.
//!
//! A device that has no entry may reach the Inbox only. An entry holds how much the device may browse
//! ([`ShareAccess`]) and the folders the user shared with it, each under a name the device sees. Whether a folder is
//! `writable` is kept here and says whether the device may change what is in the folder (it makes new files and folders,
//! renames and removes them as the user does). The Inbox is a drop box whatever the device is granted: see `files::access`.
//! The folder of the Inbox is `inbox` of the file when the user chose one, and else the default the service was started
//! with.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use iroh::EndpointId;
use pairpane_core::listing::platform::is_special_windows_name;
use pairpane_core::model::{DeviceSharing, ShareAccess, SharedFolder, SharingChange};
use pairpane_core::vfs::{is_remote_name, share_root::ShareRoot};
use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

use crate::devices::{MAX_NAME_CHARS, is_invisible, validate_name};
use crate::error::{Error, Result};
use crate::fsutil;

/// The file name in the link's folder.
pub const SHARING_FILE_NAME: &str = "link-sharing.json";

/// The name of the Inbox the device always sees.
pub const INBOX_ROOT: &str = "Inbox";
/// The name of the home folder under full access.
pub const HOME_ROOT: &str = "Home";
/// The name of the whole disk under full access (on Unix).
pub const COMPUTER_ROOT: &str = "Computer";

/// The most folders shared with one device.
pub const MAX_FOLDERS: usize = 32;

/// The largest sharing file that is read; a file of 32 folders for each of a hundred devices is a fraction of it.
const MAX_FILE_BYTES: u64 = 256 * 1024;
/// The version of the file's layout.
const FILE_VERSION: u32 = 2;
/// The first version whose `writable` and full access were confirmed by the user. Version 1 was written by the build that
/// could only read from a device (its `writable` was kept without a question and promised read-only, and its full access
/// meant browsing), so a folder of such a file is read-only when loaded and a device with full access is back to its shared
/// folders, until the user allows it again with the question of this build. A build that knows version 1 only treats a
/// version 2 file as a newer one: it shares the Inbox only.
const FIRST_CONFIRMED_VERSION: u32 = 2;
/// The longest base of a name made from a folder's own name, so that a number fits after it.
const BASE_CHARS: usize = MAX_NAME_CHARS - 8;

/// What one device may reach.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    access: ShareAccess,
    #[serde(default)]
    folders: Vec<SharedFolder>,
}

impl Default for Entry {
    fn default() -> Self {
        Self {
            access: ShareAccess::Inbox,
            folders: Vec::new(),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Body {
    version: u32,
    #[serde(default)]
    inbox: Option<String>,
    #[serde(default)]
    devices: BTreeMap<String, Entry>,
}

/// The sharing file and what it says. Every change is written before it is kept in memory, so a failed write changes
/// nothing.
#[derive(Debug)]
pub struct SharingStore {
    dir: PathBuf,
    inbox: Option<String>,
    devices: BTreeMap<String, Entry>,
    /// The file is of a newer version: it is not read further, changed or overwritten.
    locked: bool,
}

impl SharingStore {
    /// Opens the sharing of the folder `dir`; no file is nothing shared. A file that is damaged is moved aside.
    pub fn open(dir: &Path) -> Result<Self> {
        let mut store = Self {
            dir: dir.to_owned(),
            inbox: None,
            devices: BTreeMap::new(),
            locked: false,
        };

        let path = dir.join(SHARING_FILE_NAME);
        let loaded = match fsutil::read_capped(&path, MAX_FILE_BYTES) {
            Ok(Some(bytes)) => parse(&bytes),
            Ok(None) => return Ok(store),
            Err(error) if error.kind() == std::io::ErrorKind::InvalidData => Loaded::Damaged,
            Err(error) => return Err(error.into()),
        };

        match loaded {
            Loaded::Ready(body) => (store.inbox, store.devices) = (body.inbox, body.devices),
            Loaded::Newer => store.locked = true,
            Loaded::Damaged => {
                tracing::warn!("the sharing file is damaged and was moved aside");
                move_aside(dir)?;
            }
        }

        Ok(store)
    }

    /// Whether the file is of a newer version, so nothing can be changed.
    pub fn is_locked(&self) -> bool {
        self.locked
    }

    /// The Inbox the user chose, `None` for the default.
    pub fn inbox(&self) -> Option<PathBuf> {
        self.inbox.as_ref().map(PathBuf::from)
    }

    /// What the device may reach: an entry that is not there, or a locked file, is the Inbox only.
    pub fn sharing(&self, node: &EndpointId) -> DeviceSharing {
        let key = node.to_string();
        let entry = if self.locked {
            Entry::default()
        } else {
            self.devices.get(&key).cloned().unwrap_or_default()
        };

        DeviceSharing {
            node_id: key,
            access: entry.access,
            folders: entry.folders,
        }
    }

    /// Chooses the folder of the Inbox: an absolute path (`Error::InvalidShare` for a relative one, or one that is not valid
    /// UTF-8), or `None` for the default. The folder is not looked at here (see [`Link::set_inbox`](crate::Link::set_inbox)).
    /// A locked file is [`Error::SharingLocked`].
    pub fn set_inbox(&mut self, path: Option<&Path>) -> Result<()> {
        self.ensure_open()?;

        let text = match path {
            Some(path) if path.is_absolute() => Some(path.to_str().ok_or(Error::InvalidShare)?.to_owned()),
            Some(_) => return Err(Error::InvalidShare),
            None => None,
        };

        self.commit(text, self.devices.clone())
    }

    /// Applies `change` to the device's entry.
    pub fn change(&mut self, node: &EndpointId, change: SharingChange) -> Result<DeviceSharing> {
        self.ensure_open()?;

        let mut entry = self.entry_of(node);
        match change {
            SharingChange::Access { access } => entry.access = access,
            SharingChange::Remove { name } => {
                let at = position(&entry.folders, &name).ok_or(Error::UnknownShare)?;
                entry.folders.remove(at);
            }
            SharingChange::Writable { name, writable } => {
                let at = position(&entry.folders, &name).ok_or(Error::UnknownShare)?;
                entry.folders[at].writable = writable;
            }
        }

        self.put(node, entry)
    }

    /// Shares the folder `path` with the device, under the folder's own name made unique among the device's folders
    /// (`Photos`, `Photos 2`). The folder must be one that can be shared (see [`ShareRoot::open`]). This does not change
    /// how much the device may browse.
    pub fn add_folder(&mut self, node: &EndpointId, path: &Path, writable: bool) -> Result<DeviceSharing> {
        self.ensure_open()?;

        let mut entry = self.entry_of(node);
        if entry.folders.len() >= MAX_FOLDERS {
            return Err(Error::TooManyShares);
        }

        ShareRoot::open(path).map_err(|_| Error::InvalidShare)?;
        let text = path.to_str().ok_or(Error::InvalidShare)?;

        entry.folders.push(SharedFolder {
            name: unique_name(&entry.folders, path),
            path: text.to_owned(),
            writable,
        });

        self.put(node, entry)
    }

    /// Forgets everything shared with the device, which is back to the Inbox only. `true` when there was an entry. A
    /// locked file is left as it is.
    pub fn forget(&mut self, node: &EndpointId) -> Result<bool> {
        if self.locked {
            return Ok(false);
        }

        let mut next = self.devices.clone();
        if next.remove(&node.to_string()).is_none() {
            return Ok(false);
        }

        self.commit(self.inbox.clone(), next)?;
        Ok(true)
    }

    fn ensure_open(&self) -> Result<()> {
        if self.locked {
            return Err(Error::SharingLocked);
        }

        Ok(())
    }

    fn entry_of(&self, node: &EndpointId) -> Entry {
        self.devices.get(&node.to_string()).cloned().unwrap_or_default()
    }

    /// Keeps `entry` for the device (nothing at all for the default one) and says what it is now.
    fn put(&mut self, node: &EndpointId, entry: Entry) -> Result<DeviceSharing> {
        let mut next = self.devices.clone();
        if entry == Entry::default() {
            next.remove(&node.to_string());
        } else {
            next.insert(node.to_string(), entry);
        }

        self.commit(self.inbox.clone(), next)?;
        Ok(self.sharing(node))
    }

    fn commit(&mut self, inbox: Option<String>, next: BTreeMap<String, Entry>) -> Result<()> {
        let body = Body {
            version: FILE_VERSION,
            inbox,
            devices: next,
        };
        let bytes = serde_json::to_vec_pretty(&body).map_err(|_| Error::InvalidShare)?;

        fsutil::write_atomic(&self.dir, SHARING_FILE_NAME, &bytes)?;

        (self.inbox, self.devices) = (body.inbox, body.devices);
        Ok(())
    }
}

/// The Inbox the user chose, as the sharing file of the folder `dir` says, `None` for the default (and for no file, a file of
/// a newer version, or one that cannot be read). The file is only read: unlike [`SharingStore::open`] it never moves one
/// aside, so it is for a service that is not running (and holds no lock on the folder).
pub fn chosen_inbox(dir: &Path) -> Result<Option<PathBuf>> {
    let loaded = match fsutil::read_capped(&dir.join(SHARING_FILE_NAME), MAX_FILE_BYTES) {
        Ok(Some(bytes)) => parse(&bytes),
        Ok(None) => return Ok(None),
        Err(error) if error.kind() == std::io::ErrorKind::InvalidData => return Ok(None),
        Err(error) => return Err(error.into()),
    };

    match loaded {
        Loaded::Ready(body) => Ok(body.inbox.map(PathBuf::from)),
        Loaded::Newer | Loaded::Damaged => Ok(None),
    }
}

/// Where the folder called `name` is in the list: names are compared without regard to case.
fn position(folders: &[SharedFolder], name: &str) -> Option<usize> {
    let name = name.to_lowercase();

    folders.iter().position(|folder| folder.name.to_lowercase() == name)
}

/// A name for the folder at `path` that no folder of the list has yet: its own name, or with ` 2`, ` 3` after it.
fn unique_name(folders: &[SharedFolder], path: &Path) -> String {
    let base = base_name(path);
    if position(folders, &base).is_none() {
        return base;
    }

    // There are at most MAX_FOLDERS folders, so one of these is free.
    (2..)
        .map(|number| format!("{base} {number}"))
        .find(|name| position(folders, name).is_none())
        .unwrap_or(base)
}

/// The folder's own name, cleaned so that it is allowed as a name (see [`check_share_name`]): what is not allowed in it is
/// dropped, and `Folder` stands for a folder with no usable name (a drive's root, say).
fn base_name(path: &Path) -> String {
    let own = path.file_name().map(|name| name.to_string_lossy().into_owned());
    let cleaned: String = own
        .unwrap_or_default()
        .trim()
        .nfc()
        .filter(|c| !c.is_control() && !is_invisible(*c))
        .take(BASE_CHARS)
        .collect();

    match check_share_name(cleaned.trim_end()) {
        Ok(name) => name,
        Err(_) => "Folder".to_owned(),
    }
}

/// A name a device may see a shared folder under: a device name's rules ([`validate_name`]), one plain name, not one
/// that Windows reads as something else, and not one of the roots a device is shown by itself (`Inbox`, `Home`,
/// `Computer`, `Drive C`).
pub fn check_share_name(name: &str) -> Result<String> {
    let name = validate_name(name).map_err(|_| Error::InvalidShare)?;

    if !is_remote_name(&name) || is_special_windows_name(&name) || is_reserved_root(&name) {
        return Err(Error::InvalidShare);
    }

    Ok(name)
}

/// Whether `name` is one of the names of the roots that are not a shared folder, in any case.
fn is_reserved_root(name: &str) -> bool {
    let lower = name.to_lowercase();
    let is_drive = lower.strip_prefix("drive ").is_some_and(|letter| {
        let mut chars = letter.chars();
        chars.next().is_some_and(|c| c.is_ascii_alphabetic()) && chars.next().is_none()
    });

    is_drive
        || [INBOX_ROOT, HOME_ROOT, COMPUTER_ROOT]
            .iter()
            .any(|root| root.to_lowercase() == lower)
}

enum Loaded {
    Ready(Body),
    Newer,
    Damaged,
}

/// The records of a sharing file, checked: the known version, valid names, no name twice for one device, absolute paths
/// and not too many folders. A newer version is not looked into. Folders of an older version are read-only and full access
/// is not kept (see [`FIRST_CONFIRMED_VERSION`]); the file is not rewritten until the next change.
fn parse(bytes: &[u8]) -> Loaded {
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(bytes) else {
        return Loaded::Damaged;
    };

    let version = match value.get("version").and_then(serde_json::Value::as_u64) {
        Some(version) if version > u64::from(FILE_VERSION) => return Loaded::Newer,
        Some(version) if (1..=u64::from(FILE_VERSION)).contains(&version) => version,
        _ => return Loaded::Damaged,
    };

    match serde_json::from_value::<Body>(value) {
        Ok(mut body) if is_valid(&body) => {
            if version < u64::from(FIRST_CONFIRMED_VERSION) {
                make_read_only(&mut body);
            }

            Loaded::Ready(body)
        }
        _ => Loaded::Damaged,
    }
}

/// Takes the right to change away from every folder of every device, and full access (which now lets a device change
/// anything) back to the shared folders.
fn make_read_only(body: &mut Body) {
    for entry in body.devices.values_mut() {
        if entry.access == ShareAccess::Full {
            entry.access = ShareAccess::Folders;
        }

        for folder in &mut entry.folders {
            folder.writable = false;
        }
    }
}

fn is_valid(body: &Body) -> bool {
    if body.inbox.as_deref().is_some_and(|path| !Path::new(path).is_absolute()) {
        return false;
    }

    body.devices.iter().all(|(key, entry)| {
        let folders_ok = entry.folders.len() <= MAX_FOLDERS
            && entry.folders.iter().enumerate().all(|(index, folder)| {
                let name_ok = check_share_name(&folder.name).is_ok_and(|name| name == folder.name);
                let unique = position(&entry.folders[..index], &folder.name).is_none();

                name_ok && unique && Path::new(&folder.path).is_absolute()
            });

        key.parse::<EndpointId>().is_ok() && folders_ok
    })
}

/// Moves the file that cannot be read aside, to `link-sharing.json.bad-<milliseconds>` (with `-<n>` added when that name
/// is taken), so the records can be recovered by hand. The service holds the lock on the folder, so no other writer
/// is at work.
fn move_aside(dir: &Path) -> Result<()> {
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis());

    let mut aside = dir.join(format!("{SHARING_FILE_NAME}.bad-{millis}"));
    for attempt in 1.. {
        if std::fs::symlink_metadata(&aside).is_err() {
            break;
        }
        aside = dir.join(format!("{SHARING_FILE_NAME}.bad-{millis}-{attempt}"));
    }

    std::fs::rename(dir.join(SHARING_FILE_NAME), aside)?;
    Ok(())
}

#[cfg(test)]
#[path = "sharing_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "sharing_inbox_tests.rs"]
mod inbox_tests;
