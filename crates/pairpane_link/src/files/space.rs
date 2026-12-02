//! The free space an upload leaves on the disk of this computer.
//!
//! A device may not take the disk below a floor ([`floor`]): the larger of 1 GiB and 2 % of the disk, but never more than a
//! tenth of the disk, so a small disk is not refused whole. It is looked at when a file or a folder is made and before every
//! frame of bytes is written. The frames that are being written at that moment, by this upload and the others, are counted
//! ([`Reserved`]), so uploads that run together cannot jointly cross the floor between two looks: a frame is written only
//! when the free space less the bytes the other uploads are writing, and this frame, is still above the floor. The count is
//! one for the service, whatever disk a file is on, which can only refuse a frame too early by what the writes of the moment
//! add up to.

use std::sync::atomic::{AtomicU64, Ordering};

use pairpane_core::vfs::share_root::ShareRoot;

/// The least free space an upload leaves: 1 GiB, or 2 % of the disk when that is more.
const FLOOR: u64 = 1024 * 1024 * 1024;

/// The free space that is left below which no upload goes on, for a disk of `total` bytes.
pub(crate) fn floor(total: u64) -> u64 {
    FLOOR.max(total / 50).min(total / 10)
}

/// Whether the disk, which has `free` of `total` bytes free, would be below the floor after `pending` more bytes are written.
pub(super) fn is_low(free: u64, total: u64, pending: u64) -> bool {
    free.saturating_sub(pending) < floor(total)
}

/// The bytes that uploads are writing now.
#[derive(Default)]
pub struct Reserved(AtomicU64);

/// `len` bytes reserved by one write; given back when it is dropped.
pub(super) struct Reservation<'a> {
    reserved: &'a Reserved,
    len: u64,
    /// What the others had reserved when this was.
    others: u64,
}

impl Reserved {
    /// Reserves `len` bytes for a write.
    pub(super) fn hold(&self, len: u64) -> Reservation<'_> {
        Reservation {
            reserved: self,
            len,
            others: self.0.fetch_add(len, Ordering::AcqRel),
        }
    }

    /// How many bytes are reserved now.
    #[cfg(test)]
    pub(crate) fn total(&self) -> u64 {
        self.0.load(Ordering::Acquire)
    }
}

impl Reservation<'_> {
    /// The bytes that are to be written besides the ones of the write this is for: those of the writes that came first.
    pub(super) fn pending(&self) -> u64 {
        self.others.saturating_add(self.len)
    }
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        self.reserved.0.fetch_sub(self.len, Ordering::AcqRel);
    }
}

/// The free and the whole space of a disk as a test says it is: its own free space, when it gave one.
#[cfg(test)]
pub(super) fn as_seen(ctx: &crate::link::ctx::Ctx, seen: std::io::Result<(u64, u64)>) -> std::io::Result<(u64, u64)> {
    match ctx.hooks.free_space.load(Ordering::Relaxed) {
        0 => seen,
        free => Ok((free, seen.map_or(0, |(_, total)| total))),
    }
}

#[cfg(not(test))]
pub(super) fn as_seen(_ctx: &crate::link::ctx::Ctx, seen: std::io::Result<(u64, u64)>) -> std::io::Result<(u64, u64)> {
    seen
}

/// Whether the disk of the folder that the new entry `names` of the root `share` is made in is below the floor: that folder
/// may be on another disk than the root. A disk that cannot say is taken as one that has room.
pub(super) fn folder_is_low(ctx: &crate::link::ctx::Ctx, share: &ShareRoot, names: &[&str]) -> bool {
    as_seen(ctx, share.free_space_at(names)).is_ok_and(|(free, total)| is_low(free, total, 0))
}

#[cfg(test)]
mod tests {
    use super::{Reserved, floor, is_low};

    const GIB: u64 = 1024 * 1024 * 1024;

    #[test]
    fn the_floor_is_a_gib_or_two_percent_and_never_more_than_a_tenth_of_a_small_disk() {
        assert_eq!(floor(1024 * GIB), 1024 * GIB / 50);
        assert_eq!(floor(100 * GIB), 2 * GIB);
        assert_eq!(floor(20 * GIB), GIB);
        // A disk of 5 GiB is not refused whole: a tenth of it is the most that is kept.
        assert_eq!(floor(5 * GIB), GIB / 2);
        assert_eq!(floor(0), 0);
    }

    #[test]
    fn what_is_being_written_is_counted_against_the_floor_until_it_is_on_the_disk() {
        let reserved = Reserved::default();
        let total = 100 * GIB;
        let free = floor(total) + 300;

        let first = reserved.hold(200);
        assert!(!is_low(free, total, first.pending()));

        let second = reserved.hold(200);
        assert!(is_low(free, total, second.pending()));
        assert_eq!(reserved.total(), 400);

        drop(first);
        drop(second);
        assert_eq!(reserved.total(), 0);
        assert!(!is_low(free, total, reserved.hold(200).pending()));
    }
}
