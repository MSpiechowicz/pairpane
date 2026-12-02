//! What an item is on its disk, to tell it from another and from itself later: the [`ItemId`] of `below_write`.
//!
//! Unix: the device and the inode, and the birth time of the item where the filesystem keeps one (Linux `statx`, the
//! `st_birthtime` of macOS). An inode number is given again once its file is deleted, so the birth time is what tells a file
//! that was deleted and one made after it apart; where the filesystem has no birth time, or the system cannot say it, the
//! id is the device and the inode alone and a number given again is taken for the same item (a residual of those filesystems;
//! on the others one made and removed within one tick of the system's clock shares it too). Every way of reading an id
//! (from the open handle of the item, from its name in an open folder) gives one value for one item.
//!
//! Windows: the volume serial number and the 128-bit file id of a handle (`FileIdInfo`), which also tells a file from one
//! made after it in its place; a volume that has no such id (FAT) gives the 64-bit file index of the handle instead. It is
//! read through a handle that does not follow a link, so what is meant is the item itself and never how its path is
//! spelled: another case, an 8.3 name or a letter that folds to one all lead to one id.

#[cfg(unix)]
use std::io;
#[cfg(unix)]
use std::os::fd::AsFd;

#[cfg(unix)]
use rustix::fs::Stat;

/// What an item is on its disk. Two reads of one item are equal; so is no other item's, but for the residuals above.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ItemId(Raw);

/// The device, the inode and the birth time (seconds and nanoseconds) when there is one.
#[cfg(unix)]
type Raw = (u64, u64, Option<(i64, i64)>);

/// The volume serial number, and the id of the item on it.
#[cfg(windows)]
type Raw = (u64, u128);

#[cfg(target_os = "linux")]
impl ItemId {
    /// The id of what the open handle `fd` holds (a handle opened with `O_PATH` too).
    pub(super) fn of_fd(fd: impl AsFd) -> io::Result<Self> {
        statx(fd, "", rustix::fs::AtFlags::EMPTY_PATH)
    }

    /// The id of the entry `name` of the folder `parent`, without following a link.
    pub(super) fn at(parent: impl AsFd, name: &str) -> io::Result<Self> {
        statx(parent, name, rustix::fs::AtFlags::SYMLINK_NOFOLLOW)
    }

    /// Whether `stat`, read from the same item, is the one this id was read from (the device and the inode).
    pub(super) fn is_of(&self, stat: &Stat) -> bool {
        let (major, minor) = (rustix::fs::major(stat.st_dev), rustix::fs::minor(stat.st_dev));

        (self.0.0, self.0.1) == (device(major, minor), stat.st_ino)
    }
}

#[cfg(target_os = "linux")]
fn device(major: u32, minor: u32) -> u64 {
    (u64::from(major) << 32) | u64::from(minor)
}

/// The id of the item `name` of `fd` (`""` for the item `fd` is), by one call that gives the device, the inode and the
/// birth time of one item together.
#[cfg(target_os = "linux")]
fn statx(fd: impl AsFd, name: &str, flags: rustix::fs::AtFlags) -> io::Result<ItemId> {
    use rustix::fs::StatxFlags;

    let found = rustix::fs::statx(fd, name, flags, StatxFlags::INO | StatxFlags::BTIME).map_err(io::Error::from)?;
    let born = (found.stx_mask & StatxFlags::BTIME.bits() != 0)
        .then(|| (found.stx_btime.tv_sec, i64::from(found.stx_btime.tv_nsec)));

    Ok(ItemId((
        device(found.stx_dev_major, found.stx_dev_minor),
        found.stx_ino,
        born,
    )))
}

#[cfg(all(unix, not(target_os = "linux")))]
impl ItemId {
    /// The id of what the open handle `fd` holds.
    pub(super) fn of_fd(fd: impl AsFd) -> io::Result<Self> {
        Ok(Self::of_stat(&rustix::fs::fstat(fd).map_err(io::Error::from)?))
    }

    /// The id of the entry `name` of the folder `parent`, without following a link.
    pub(super) fn at(parent: impl AsFd, name: &str) -> io::Result<Self> {
        let stat = rustix::fs::statat(parent, name, rustix::fs::AtFlags::SYMLINK_NOFOLLOW).map_err(io::Error::from)?;

        Ok(Self::of_stat(&stat))
    }

    /// Whether `stat`, read from the same item, is the one this id was read from (the device and the inode).
    pub(super) fn is_of(&self, stat: &Stat) -> bool {
        (self.0.0, self.0.1) == (stat.st_dev as u64, stat.st_ino)
    }

    fn of_stat(stat: &Stat) -> Self {
        // The birth time is kept by macOS; the other systems give none here.
        #[cfg(target_vendor = "apple")]
        let born = Some((stat.st_birthtime, stat.st_birthtime_nsec));
        #[cfg(not(target_vendor = "apple"))]
        let born = None;

        Self((stat.st_dev as u64, stat.st_ino, born))
    }
}

#[cfg(windows)]
impl ItemId {
    /// The id of what the open handle `file` holds.
    pub(super) fn of_file(file: &std::fs::File) -> std::io::Result<Self> {
        match crate::ops::below_write_win::file_id(file) {
            Ok((volume, id)) => Ok(Self((volume, id))),
            // A volume without the 128-bit id (FAT): the 64-bit index of the handle, which that volume gives its items.
            Err(_) => {
                let info = winapi_util::file::information(file)?;

                Ok(Self((info.volume_serial_number(), u128::from(info.file_index()))))
            }
        }
    }

    /// The id of what is at `path` now, read through a handle opened for its attributes only that does not follow a link
    /// (a link has the id of the link itself).
    pub(super) fn of_path(path: &std::path::Path) -> std::io::Result<Self> {
        use std::fs::OpenOptions;
        use std::os::windows::fs::OpenOptionsExt;

        use crate::ops::open::{BACKUP_SEMANTICS, OPEN_REPARSE_POINT};

        // Windows `FILE_READ_ATTRIBUTES`: a file that is locked or cannot be read still has an identity.
        const READ_ATTRIBUTES: u32 = 0x0080;

        let file = OpenOptions::new()
            .access_mode(READ_ATTRIBUTES)
            .custom_flags(BACKUP_SEMANTICS | OPEN_REPARSE_POINT)
            .open(path)?;

        Self::of_file(&file)
    }
}

#[cfg(all(test, unix))]
impl ItemId {
    /// The id of an item with these parts, for a test of how ids are told apart.
    pub(super) fn from_parts(device: u64, inode: u64, born: Option<(i64, i64)>) -> Self {
        Self((device, inode, born))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::ItemId;

    /// An inode number given again to a file made after the first was deleted is not the first file: the birth time says so.
    #[test]
    fn an_inode_given_again_is_not_the_item_that_had_it_when_the_birth_time_is_known() {
        let first = ItemId::from_parts(7, 42, Some((1_700_000_000, 5)));
        let again = ItemId::from_parts(7, 42, Some((1_700_000_100, 9)));

        assert_ne!(first, again);
        assert_eq!(first, ItemId::from_parts(7, 42, Some((1_700_000_000, 5))));
        assert_ne!(first, ItemId::from_parts(7, 43, Some((1_700_000_000, 5))));
        assert_ne!(first, ItemId::from_parts(8, 42, Some((1_700_000_000, 5))));
    }

    /// Without a birth time there is nothing to tell them by: the residual of a filesystem that keeps none.
    #[test]
    fn without_a_birth_time_the_device_and_the_inode_are_the_id() {
        assert_eq!(ItemId::from_parts(7, 42, None), ItemId::from_parts(7, 42, None));
        assert_ne!(ItemId::from_parts(7, 42, None), ItemId::from_parts(7, 43, None));
    }
}
