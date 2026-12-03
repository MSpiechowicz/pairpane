//! Which paired devices may send this computer their clipboard, kept in `link-clipboard.json` of the link's folder.
//!
//! It is a file of its own, like the sharing file, for the same reason: the device list is refused by a build that does
//! not know its layout, so a field added there would make an older build lose the list. A device that has no entry is
//! accepted (the user turns a device off, not on), unless the file once was damaged. An entry holds `accept`, whether
//! the clipboard of the device is taken, and `sync`, whether the clipboard is kept in step with the device without a
//! command. Keeping in step is a clipboard taken, so `sync` holds only with `accept`: turning it on turns `accept` on,
//! turning `accept` off turns it off, and a file that says `sync` without `accept` is read as not synced. A device that
//! has no entry is not synced.
//!
//! A file that cannot be read is copied aside before it is replaced (the same bytes only once, a file that is larger
//! than the limit only as far as it; once `fsutil::MAX_COPIES` copies are kept a new one is not copied, which is
//! logged; see `fsutil::copy_aside`), and a file that says the opposite of what the user chose
//! must not be guessed: from then on no device is accepted until the user turns it on. That is kept in the fresh file
//! that is written over the damaged one, as `default_accept: false`, so a device with no entry stays turned away across
//! a restart too, and a device paired later starts off. When that file cannot be written the damaged one stays, and is
//! met as damaged by the next start. A file of a newer version is left as it is: every device is turned
//! away, and every change is refused with [`Error::ClipLocked`].

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use iroh::EndpointId;
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::fsutil;

/// The file name in the link's folder.
pub const CLIP_FILE_NAME: &str = "link-clipboard.json";

/// The largest file that is read; an entry is about 100 bytes, so it holds thousands of devices.
const MAX_FILE_BYTES: u64 = 256 * 1024;

/// The version of the file's layout.
const FILE_VERSION: u32 = 1;

/// What the user chose for one device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClipSetting {
    /// Whether the clipboard that the device sends is taken.
    #[serde(default = "yes")]
    pub accept: bool,
    /// Whether the clipboard is kept in step with the device without a command. Only when the clipboard of the device
    /// is accepted too (see [`ClipStore::setting`]).
    #[serde(default)]
    pub sync: bool,
}

fn yes() -> bool {
    true
}

fn is_yes(value: &bool) -> bool {
    *value
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Body {
    version: u32,
    /// What a device with no entry is: `false` once the file has been damaged (and then it is always written).
    #[serde(default = "yes", skip_serializing_if = "is_yes")]
    default_accept: bool,
    #[serde(default)]
    devices: BTreeMap<String, ClipSetting>,
}

/// The clipboard file and what it says. Every change is written before it is kept in memory, so a failed write changes
/// nothing.
#[derive(Debug)]
pub struct ClipStore {
    dir: PathBuf,
    default_accept: bool,
    devices: BTreeMap<String, ClipSetting>,
    /// The file is of a newer version: it is not read further, changed or overwritten.
    locked: bool,
}

impl ClipStore {
    /// Opens the clipboard settings of the folder `dir`; no file is every device accepted. A file that is damaged is
    /// copied aside and replaced at once by one that accepts no device (and no device is accepted, whether or not that
    /// could be written).
    pub fn open(dir: &Path) -> Result<Self> {
        let mut store = Self {
            dir: dir.to_owned(),
            default_accept: true,
            devices: BTreeMap::new(),
            locked: false,
        };

        let read = fsutil::read_capped(&dir.join(CLIP_FILE_NAME), MAX_FILE_BYTES);
        let loaded = match read {
            Ok(None) => return Ok(store),
            Ok(Some(bytes)) => parse(&bytes),
            // A file of more than the limit is as damaged as one that is not JSON.
            Err(error) if error.kind() == std::io::ErrorKind::InvalidData => Loaded::Damaged,
            Err(error) => return Err(error.into()),
        };

        store.adopt(loaded);

        Ok(store)
    }

    fn adopt(&mut self, loaded: Loaded) {
        match loaded {
            Loaded::Newer => self.locked = true,
            Loaded::Damaged => self.turn_everyone_away(),
            Loaded::Ready(body) => {
                self.default_accept = body.default_accept;
                self.devices = body.devices;
            }
        }
    }

    /// No device is accepted, and the file that cannot be read is copied aside and written over at once by one that says
    /// so. The refusal is held in memory first and does not depend on the files: when they cannot be written (a folder
    /// that is read only, a disk that is full) the damaged file stays where it is, which the next start meets as damaged
    /// again, so refusing everyone is never lost to a start that sees no file (which would accept everyone).
    fn turn_everyone_away(&mut self) {
        self.default_accept = false;

        let kept = fsutil::copy_aside(&self.dir, CLIP_FILE_NAME, MAX_FILE_BYTES).and_then(|()| {
            let bytes = Self::bytes(false, &BTreeMap::new())?;

            fsutil::write_atomic(&self.dir, CLIP_FILE_NAME, &bytes)
        });
        match kept {
            Ok(()) => tracing::warn!(
                "the clipboard file is damaged and was copied aside; no device is accepted until turned on"
            ),
            Err(error) => {
                tracing::warn!(%error, "the clipboard file is damaged and could not be replaced; no device is accepted until turned on")
            }
        }
    }

    /// Whether the file is of a newer version, so nothing can be changed.
    pub fn is_locked(&self) -> bool {
        self.locked
    }

    /// What is chosen for the device: no entry is what a device with none is, and a locked file accepts nobody. `sync` is
    /// never true where `accept` is not.
    pub fn setting(&self, node: &EndpointId) -> ClipSetting {
        if self.locked {
            return ClipSetting {
                accept: false,
                sync: false,
            };
        }

        let setting = self
            .devices
            .get(&node.to_string())
            .copied()
            .unwrap_or_else(|| self.baseline());

        // A file that says it is kept in step with a device it turns away is not believed: what is not taken is not kept.
        ClipSetting {
            sync: setting.accept && setting.sync,
            ..setting
        }
    }

    /// Whether the clipboard of the device is taken.
    pub fn accepts(&self, node: &EndpointId) -> bool {
        self.setting(node).accept
    }

    /// Whether the clipboard is kept in step with the device: it is taken from it, and the user chose that it is kept in
    /// step.
    pub fn syncs(&self, node: &EndpointId) -> bool {
        self.setting(node).sync
    }

    /// The devices the clipboard is kept in step with, in no particular order. These are the ones that have an entry:
    /// no device is kept in step until the user chooses it, so a device with none is not one of them. Some may no longer
    /// be paired (the caller looks).
    pub fn synced(&self) -> Vec<EndpointId> {
        self.devices
            .keys()
            .filter_map(|key| key.parse::<EndpointId>().ok())
            .filter(|node| self.syncs(node))
            .collect()
    }

    /// Takes or turns away the clipboard of the device, and says what is chosen for it now. Turning it away turns the
    /// keeping in step with the device off too.
    pub fn set_accept(&mut self, node: &EndpointId, accept: bool) -> Result<ClipSetting> {
        self.ensure_open()?;

        let entry = ClipSetting {
            accept,
            sync: accept && self.setting(node).sync,
        };

        self.put(node, entry)
    }

    /// Chooses whether the clipboard is kept in step with the device, and says what is chosen for it now. Turning it on
    /// takes the clipboard of the device too (keeping in step is taking it, and sending it).
    pub fn set_sync(&mut self, node: &EndpointId, sync: bool) -> Result<ClipSetting> {
        self.ensure_open()?;

        let entry = ClipSetting {
            accept: sync || self.setting(node).accept,
            sync,
        };

        self.put(node, entry)
    }

    /// Forgets what was chosen for the device. `true` when there was an entry. A locked file is left as it is.
    pub fn forget(&mut self, node: &EndpointId) -> Result<bool> {
        let key = node.to_string();
        if self.locked || !self.devices.contains_key(&key) {
            return Ok(false);
        }

        let mut next = self.devices.clone();
        next.remove(&key);
        self.commit(self.default_accept, next)?;

        Ok(true)
    }

    /// What a device with no entry is.
    fn baseline(&self) -> ClipSetting {
        ClipSetting {
            accept: self.default_accept,
            sync: false,
        }
    }

    fn ensure_open(&self) -> Result<()> {
        if self.locked {
            return Err(Error::ClipLocked);
        }

        Ok(())
    }

    /// Keeps `entry` for the device (nothing at all when it is what a device with no entry is) and says what it is now.
    fn put(&mut self, node: &EndpointId, entry: ClipSetting) -> Result<ClipSetting> {
        let mut next = self.devices.clone();
        if entry == self.baseline() {
            next.remove(&node.to_string());
        } else {
            next.insert(node.to_string(), entry);
        }

        self.commit(self.default_accept, next)?;
        Ok(self.setting(node))
    }

    fn commit(&mut self, default_accept: bool, next: BTreeMap<String, ClipSetting>) -> Result<()> {
        let bytes = Self::bytes(default_accept, &next)?;

        fsutil::write_atomic(&self.dir, CLIP_FILE_NAME, &bytes)?;

        (self.default_accept, self.devices) = (default_accept, next);
        Ok(())
    }

    /// The file's content for these settings.
    fn bytes(default_accept: bool, devices: &BTreeMap<String, ClipSetting>) -> std::io::Result<Vec<u8>> {
        let body = Body {
            version: FILE_VERSION,
            default_accept,
            devices: devices.clone(),
        };

        serde_json::to_vec_pretty(&body).map_err(std::io::Error::from)
    }
}

enum Loaded {
    Ready(Body),
    Newer,
    Damaged,
}

/// The records of a clipboard file, checked: the known version and a node id for every key. A newer version is not looked
/// into.
fn parse(bytes: &[u8]) -> Loaded {
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(bytes) else {
        return Loaded::Damaged;
    };

    match value.get("version").and_then(serde_json::Value::as_u64) {
        Some(version) if version > u64::from(FILE_VERSION) => return Loaded::Newer,
        Some(version) if version == u64::from(FILE_VERSION) => {}
        _ => return Loaded::Damaged,
    }

    match serde_json::from_value::<Body>(value) {
        Ok(body) if body.devices.keys().all(|key| key.parse::<EndpointId>().is_ok()) => Loaded::Ready(body),
        _ => Loaded::Damaged,
    }
}
