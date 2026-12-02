//! What each paired device made in a drop box (the Inbox), told by the id of the item on its disk.
//!
//! A drop box takes new files and folders only: what a device may remove, rename or give other permissions there is what
//! this device made, and nothing else (the temporary file an upload is put in place from, a folder an upload made). That
//! is kept here, by device and not by connection, so a device that connects again still owns what it made.
//!
//! What a device made is forgotten when what that device may reach changes, and when it is unpaired (see
//! [`Ctx::bump_sharing`](crate::link::ctx::Ctx)); every device's when the folder of the Inbox is changed; and a device's own
//! when it has made no request for [`IDLE`]. What another device may reach, and the pairing of a new one, change nothing
//! here. A device may own [`MAX_PER_DEVICE`] items; it is then told `busy` when it makes another. Ids are never evicted.
//! At the most that is a million ids a device, 40 bytes each on Unix and 32 on Windows (the birth time, or the 128-bit file
//! id, is part of what tells an item) and about twice that with the table around them: some 80 MB for a device that fills
//! its Inbox with a million items, held until it is idle for an hour.
//!
//! The upload a device has under way is told here too, whatever root it is in: the file is not to be renamed, removed or
//! given other permissions through a second stream, as the upload that is given up looks for the file by its name.

use std::collections::{HashMap, HashSet};
#[cfg(test)]
use std::sync::Arc;
use std::sync::Mutex;
#[cfg(test)]
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use iroh::EndpointId;
use pairpane_core::vfs::share_root::ItemId;

use crate::link::ctx::lock;

/// How long a device may make no request before what it made is forgotten.
pub(super) const IDLE: Duration = Duration::from_secs(60 * 60);

/// The most items one device owns at once.
pub(super) const MAX_PER_DEVICE: usize = 1_000_000;

struct Owned {
    ids: HashSet<ItemId>,
    last: Instant,
}

/// What the paired devices made, by device.
#[derive(Default)]
pub struct Made {
    devices: Mutex<HashMap<EndpointId, Owned>>,
    /// The files that uploads of each device are filling now.
    uploading: Mutex<HashMap<EndpointId, HashSet<ItemId>>>,
    /// The most items a device owns, when a test has lowered it; 0 for [`MAX_PER_DEVICE`].
    #[cfg(test)]
    cap: AtomicUsize,
    /// The removal of a parked file waits while this is set (a disk that hangs).
    #[cfg(test)]
    pub(crate) hang_discard: Arc<AtomicBool>,
}

impl Made {
    /// Notes a request of `node`: what it made is kept for [`IDLE`] more, and what a device that has been idle that long made
    /// is forgotten.
    pub(super) fn touch(&self, node: &EndpointId) {
        self.touch_at(node, Instant::now());
    }

    fn touch_at(&self, node: &EndpointId, now: Instant) {
        let mut devices = lock(&self.devices);

        devices.retain(|_, owned| now.saturating_duration_since(owned.last) < IDLE);
        if let Some(owned) = devices.get_mut(node) {
            owned.last = now;
        }
    }

    /// Whether `node` made the item.
    pub(super) fn contains(&self, node: &EndpointId, id: &ItemId) -> bool {
        lock(&self.devices)
            .get(node)
            .is_some_and(|owned| owned.ids.contains(id))
    }

    /// Whether `node` owns as many items as it may.
    pub(super) fn is_full(&self, node: &EndpointId) -> bool {
        let cap = self.cap();

        lock(&self.devices)
            .get(node)
            .is_some_and(|owned| owned.ids.len() >= cap)
    }

    #[cfg(not(test))]
    fn cap(&self) -> usize {
        MAX_PER_DEVICE
    }

    #[cfg(test)]
    fn cap(&self) -> usize {
        match self.cap.load(Ordering::Relaxed) {
            0 => MAX_PER_DEVICE,
            cap => cap,
        }
    }

    /// Notes that `node` made the item.
    pub(super) fn add(&self, node: &EndpointId, id: ItemId) {
        let mut devices = lock(&self.devices);
        let owned = devices.entry(*node).or_insert_with(|| Owned {
            ids: HashSet::new(),
            last: Instant::now(),
        });

        owned.ids.insert(id);
    }

    /// Notes that the item is gone.
    pub(super) fn forget(&self, node: &EndpointId, id: &ItemId) {
        if let Some(owned) = lock(&self.devices).get_mut(node) {
            owned.ids.remove(id);
        }
    }

    /// Notes that the item `from` is `to` now (a rename may change what an item is told by), when `node` made it.
    pub(super) fn renamed(&self, node: &EndpointId, from: &ItemId, to: ItemId) {
        if let Some(owned) = lock(&self.devices).get_mut(node)
            && owned.ids.remove(from)
        {
            owned.ids.insert(to);
        }
    }

    /// Forgets everything `node` made.
    pub(crate) fn forget_device(&self, node: &EndpointId) {
        lock(&self.devices).remove(node);
    }

    /// Forgets everything every device made.
    pub(crate) fn clear(&self) {
        lock(&self.devices).clear();
    }

    /// Notes that an upload of `node` is filling the file `id`.
    pub(super) fn begin_upload(&self, node: &EndpointId, id: ItemId) {
        lock(&self.uploading).entry(*node).or_default().insert(id);
    }

    /// Notes that the upload of `node` that was filling `id` has ended, whole or not.
    pub(super) fn end_upload(&self, node: &EndpointId, id: &ItemId) {
        let mut uploading = lock(&self.uploading);

        if let Some(ids) = uploading.get_mut(node) {
            ids.remove(id);
            if ids.is_empty() {
                uploading.remove(node);
            }
        }
    }

    /// Whether an upload of `node` is filling the item `id`.
    pub(super) fn is_uploading(&self, node: &EndpointId, id: &ItemId) -> bool {
        lock(&self.uploading).get(node).is_some_and(|ids| ids.contains(id))
    }

    /// How many items an upload of `node` is filling.
    #[cfg(test)]
    pub(crate) fn uploading_count(&self, node: &EndpointId) -> usize {
        lock(&self.uploading).get(node).map_or(0, HashSet::len)
    }

    /// How many items `node` owns.
    #[cfg(test)]
    pub(crate) fn count(&self, node: &EndpointId) -> usize {
        lock(&self.devices).get(node).map_or(0, |owned| owned.ids.len())
    }

    /// Lets a device own `cap` items instead of [`MAX_PER_DEVICE`].
    #[cfg(test)]
    pub(crate) fn set_cap(&self, cap: usize) {
        self.cap.store(cap, Ordering::Relaxed);
    }

    /// [`Made::touch`] as of `now`, for a test of the idle time.
    #[cfg(test)]
    pub(crate) fn touch_as_of(&self, node: &EndpointId, now: Instant) {
        self.touch_at(node, now);
    }
}
