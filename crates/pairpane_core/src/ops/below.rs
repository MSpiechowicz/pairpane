//! Walking below a folder without ever following a link: the part that `listed` (the files a checksum file lists) and
//! the shared folders a paired device browses (`vfs::share_root`) have in common.
//!
//! Unix: the way is walked with handles, one folder at a time (`openat` from the folder before, no-follow, folders only),
//! and each entry is looked at (`fstatat`, no-follow) and then opened and compared with what was seen, so a folder
//! swapped for a link, or an entry swapped for another, between two steps cannot send the open anywhere else: every
//! step is relative to a handle that cannot move. Windows: the way is checked name by name by path, and the file
//! opened without following a link; a folder swapped in between the look and the open is the same race the other
//! Windows jobs document.
//!
//! A walk may be given a [`Hidden`] set of folders that do not exist for it: it is never listed, never entered and
//! never looked at, and a root that is one of them, or inside one, is refused. A folder is told by what it is, not by the
//! path it was reached by (Unix: device and inode; Windows: the real path), so a link or a mount that leads to it hides
//! it too.
//!
//! Every name given here must already be a plain name (`platform::is_plain_name`); the callers check that. Errors that
//! this module makes carry a fixed text; the ones the system makes are passed on as they are.

use std::fs::{File, Metadata};
use std::io;
use std::path::Path;

use super::report::refusal;

/// A folder the walk starts from, and what a folder below it is reached as: its handle on Unix, whose steps were relative
/// to handles that cannot move, its path on Windows, which was checked name by name.
#[cfg(unix)]
pub(crate) type Folder = File;
#[cfg(windows)]
pub(crate) type Folder = std::path::PathBuf;

/// Folders that a walk behaves as if they were not there (see the head of this module). The empty set hides nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Hidden {
    /// What each folder is: its device and its inode.
    #[cfg(unix)]
    ids: Vec<(i128, i128)>,
    /// The real path of each, in lower case: Windows paths are not told apart by case.
    #[cfg(windows)]
    paths: Vec<std::path::PathBuf>,
}

/// The most folders [`Hidden::covers_folder`] climbs; a root deeper than that is refused.
#[cfg(unix)]
const MOST_ANCESTORS: usize = 512;

impl Hidden {
    /// The set that hides nothing.
    pub fn none() -> Self {
        Self::default()
    }

    /// The set of the folders at `paths`, which must exist now (a link there is followed: it is the folder it leads to).
    #[cfg(unix)]
    pub fn of(paths: &[&Path]) -> io::Result<Self> {
        let ids = paths
            .iter()
            .map(|path| {
                rustix::fs::stat(*path)
                    .map(|stat| identity(&stat))
                    .map_err(io::Error::from)
            })
            .collect::<io::Result<_>>()?;

        Ok(Self { ids })
    }

    #[cfg(windows)]
    pub fn of(paths: &[&Path]) -> io::Result<Self> {
        let paths = paths
            .iter()
            .map(|path| std::fs::canonicalize(path).map(|real| lowered(&real)))
            .collect::<io::Result<_>>()?;

        Ok(Self { paths })
    }

    /// This set and the folders at `paths` that exist now (a link there is followed). A path that cannot be looked at is
    /// left out: nothing there is known to hide. What was in the set stays, so a folder that was swapped for another at
    /// the same path hides both.
    #[cfg(unix)]
    pub fn with_existing(&self, paths: &[&Path]) -> Self {
        let mut next = self.clone();

        for path in paths {
            let Ok(stat) = rustix::fs::stat(*path) else {
                continue;
            };

            let id = identity(&stat);
            if !next.ids.contains(&id) {
                next.ids.push(id);
            }
        }

        next
    }

    #[cfg(windows)]
    pub fn with_existing(&self, paths: &[&Path]) -> Self {
        let mut next = self.clone();

        for path in paths {
            let Ok(real) = std::fs::canonicalize(path) else {
                continue;
            };

            let real = lowered(&real);
            if !next.paths.contains(&real) {
                next.paths.push(real);
            }
        }

        next
    }

    /// Whether the folder `path` leads to is hidden or inside a hidden one. A path that cannot be looked at is not (a root
    /// that is not there is not opened either).
    pub fn covers(&self, path: &Path) -> bool {
        #[cfg(unix)]
        let covered = super::open::root_folder(path).is_ok_and(|folder| self.covers_folder(&folder).unwrap_or(true));
        #[cfg(windows)]
        let covered = self.hides(path);

        covered
    }

    /// Whether the folder `folder` is hidden or inside a hidden one, found by climbing to its parents with `..`, which
    /// needs no more than the right to search each folder. An error, or a folder that is too deep, is for the caller to
    /// refuse.
    #[cfg(unix)]
    pub(crate) fn covers_folder(&self, folder: &File) -> io::Result<bool> {
        use rustix::fs::{AtFlags, fstat, statat};

        if self.ids.is_empty() {
            return Ok(false);
        }

        let mut up = String::new();
        let mut before = None;

        for _ in 0..MOST_ANCESTORS {
            let stat = if up.is_empty() {
                fstat(folder)
            } else {
                statat(folder, up.as_str(), AtFlags::empty())
            }
            .map_err(io::Error::from)?;
            let id = identity(&stat);

            if self.ids.contains(&id) {
                return Ok(true);
            }

            // The top is its own parent.
            if before == Some(id) {
                return Ok(false);
            }
            before = Some(id);

            up.push_str(if up.is_empty() { ".." } else { "/.." });
        }

        Err(refusal(io::ErrorKind::InvalidInput, "the folder is too deep"))
    }

    /// Whether the entry `stat` says is a hidden folder.
    #[cfg(unix)]
    fn has(&self, stat: &rustix::fs::Stat) -> bool {
        self.ids.contains(&identity(stat))
    }

    /// Whether `path` is hidden or inside a hidden folder. What cannot be looked at is taken to be hidden, unless it is
    /// not there.
    #[cfg(windows)]
    pub(crate) fn hides(&self, path: &Path) -> bool {
        if self.paths.is_empty() {
            return false;
        }

        match std::fs::canonicalize(path) {
            Ok(real) => {
                let real = lowered(&real);

                self.paths.iter().any(|hidden| real.starts_with(hidden))
            }
            Err(error) => error.kind() != io::ErrorKind::NotFound,
        }
    }

    /// Whether a hidden folder may be an entry of `folder`, so that its entries are worth looking at one by one.
    #[cfg(windows)]
    pub(crate) fn may_hold(&self, folder: &Path) -> bool {
        if self.paths.is_empty() {
            return false;
        }

        match std::fs::canonicalize(folder) {
            Ok(real) => {
                let real = lowered(&real);

                self.paths.iter().any(|hidden| hidden.parent() == Some(real.as_path()))
            }
            Err(_) => true,
        }
    }
}

/// What a folder is, whatever the width and the sign the system gives the fields (they differ between systems).
#[cfg(unix)]
fn identity(stat: &rustix::fs::Stat) -> (i128, i128) {
    (i128::from(stat.st_dev), i128::from(stat.st_ino))
}

#[cfg(windows)]
fn lowered(path: &Path) -> std::path::PathBuf {
    std::path::PathBuf::from(path.to_string_lossy().to_lowercase())
}

/// The error for a hidden folder: it does not exist.
pub(crate) fn not_there() -> io::Error {
    refusal(io::ErrorKind::NotFound, "it does not exist")
}

pub(crate) fn through_a_link() -> io::Error {
    refusal(io::ErrorKind::InvalidInput, "the path goes through a link")
}

fn through_a_file() -> io::Error {
    refusal(io::ErrorKind::InvalidInput, "the path goes through a file")
}

fn not_regular() -> io::Error {
    refusal(io::ErrorKind::InvalidInput, "it is not a regular file")
}

/// Opens the folder `path`, following a link there: a folder somebody chose by its path is the folder the link leads to.
/// Nothing below it is reached through a link.
#[cfg(unix)]
pub(crate) fn open_root(path: &Path) -> io::Result<Folder> {
    super::open::root_folder(path)
}

#[cfg(windows)]
pub(crate) fn open_root(path: &Path) -> io::Result<Folder> {
    Ok(path.to_owned())
}

/// Opens the folder `path` without following a link there: a link, or a Windows junction, is not there (`NotFound`). For a
/// folder nobody chose by its path, which must not lead anywhere else.
#[cfg(unix)]
pub(crate) fn open_root_no_follow(path: &Path) -> io::Result<Folder> {
    use rustix::fs::{AtFlags, CWD, FileType, Mode, OFlags, openat, statat};

    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;

    match openat(CWD, path, flags, Mode::empty()) {
        Ok(folder) => Ok(File::from(folder)),
        Err(error) => {
            let seen = statat(CWD, path, AtFlags::SYMLINK_NOFOLLOW);
            let is_link = seen.is_ok_and(|stat| FileType::from_raw_mode(stat.st_mode) == FileType::Symlink);

            Err(if is_link { not_there() } else { io::Error::from(error) })
        }
    }
}

#[cfg(windows)]
pub(crate) fn open_root_no_follow(path: &Path) -> io::Result<Folder> {
    // A symbolic link and a junction are both told as a link.
    if std::fs::symlink_metadata(path)?.file_type().is_symlink() {
        return Err(not_there());
    }

    Ok(path.to_owned())
}

/// The entry `name` of `dir`, looked at without following a link.
#[cfg(unix)]
pub(crate) fn look(dir: &File, name: &str) -> io::Result<rustix::fs::Stat> {
    rustix::fs::statat(dir, name, rustix::fs::AtFlags::SYMLINK_NOFOLLOW).map_err(io::Error::from)
}

/// [`look`], where a hidden entry is not there.
#[cfg(unix)]
pub(crate) fn look_visible(dir: &File, name: &str, hidden: &Hidden) -> io::Result<rustix::fs::Stat> {
    let stat = look(dir, name)?;

    if hidden.has(&stat) {
        return Err(not_there());
    }

    Ok(stat)
}

/// Opens the entry `name` of `dir` as what was seen there, and checks the open is that very entry.
#[cfg(unix)]
pub(crate) fn enter(dir: &File, name: &str, seen: &rustix::fs::Stat, flags: rustix::fs::OFlags) -> io::Result<File> {
    use rustix::fs::{Mode, OFlags, openat};

    let flags = flags | OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let file = File::from(openat(dir, name, flags, Mode::empty()).map_err(io::Error::from)?);
    let now = rustix::fs::fstat(&file).map_err(io::Error::from)?;

    if (now.st_dev, now.st_ino) != (seen.st_dev, seen.st_ino) {
        return Err(refusal(io::ErrorKind::Other, "it changed while it was being checked"));
    }

    Ok(file)
}

/// Opens the folder `names` lead to below the folder `base`, one folder at a time from the handle of the one before. A
/// link or a file on the way is refused with a fixed text; no names give `base` itself.
pub(crate) fn walk_folders(base: &Folder, names: &[&str]) -> io::Result<Folder> {
    walk_folders_hiding(base, names, &Hidden::none())
}

/// [`walk_folders`], where a hidden folder on the way is not there.
#[cfg(unix)]
pub(crate) fn walk_folders_hiding(base: &Folder, names: &[&str], hidden: &Hidden) -> io::Result<Folder> {
    use rustix::fs::{FileType, OFlags};

    let mut dir = base.try_clone()?;

    for name in names {
        let seen = look_visible(&dir, name, hidden)?;

        dir = match FileType::from_raw_mode(seen.st_mode) {
            FileType::Directory => enter(&dir, name, &seen, OFlags::DIRECTORY)?,
            FileType::Symlink => return Err(through_a_link()),
            _ => return Err(through_a_file()),
        };
    }

    Ok(dir)
}

#[cfg(windows)]
pub(crate) fn walk_folders_hiding(base: &Folder, names: &[&str], hidden: &Hidden) -> io::Result<Folder> {
    let mut path = base.clone();

    for name in names {
        path.push(name);

        check_folder(&path)?;
        if hidden.hides(&path) {
            return Err(not_there());
        }
    }

    Ok(path)
}

/// Checks that the entry at `path` is a real folder, as the walk goes down by path.
#[cfg(windows)]
fn check_folder(path: &Path) -> io::Result<()> {
    let meta = std::fs::symlink_metadata(path)?;

    if meta.file_type().is_symlink() {
        Err(through_a_link())
    } else if !meta.is_dir() {
        Err(through_a_file())
    } else {
        Ok(())
    }
}

/// Opens the regular file `names` lead to below the folder `base` for reading, with its metadata. A link on the way or at
/// the file, a folder where the file should be and a file where a folder should be are refused with a fixed text.
/// `names` is not empty.
pub(crate) fn open_regular(base: &Folder, names: &[&str]) -> io::Result<(File, Metadata)> {
    open_regular_hiding(base, names, &Hidden::none())
}

/// [`open_regular`], where a hidden folder on the way, or as the entry, is not there.
#[cfg(unix)]
pub(crate) fn open_regular_hiding(base: &Folder, names: &[&str], hidden: &Hidden) -> io::Result<(File, Metadata)> {
    use rustix::fs::{FileType, OFlags};

    let Some((last, folders)) = names.split_last() else {
        return Err(not_regular());
    };

    let dir = walk_folders_hiding(base, folders, hidden)?;

    let seen = look_visible(&dir, last, hidden)?;
    match FileType::from_raw_mode(seen.st_mode) {
        FileType::RegularFile => {}
        FileType::Symlink => return Err(through_a_link()),
        _ => return Err(not_regular()),
    }

    // Never waits on a pipe that slips in, never takes a terminal.
    let file = enter(&dir, last, &seen, OFlags::NONBLOCK | OFlags::NOCTTY)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(not_regular());
    }

    Ok((file, meta))
}

#[cfg(windows)]
pub(crate) fn open_regular_hiding(base: &Folder, names: &[&str], hidden: &Hidden) -> io::Result<(File, Metadata)> {
    use std::fs;

    let Some((last, folders)) = names.split_last() else {
        return Err(not_regular());
    };

    let mut path = walk_folders_hiding(base, folders, hidden)?;
    path.push(last);

    if hidden.hides(&path) {
        return Err(not_there());
    }

    let meta = fs::symlink_metadata(&path)?;
    if meta.file_type().is_symlink() {
        return Err(through_a_link());
    }
    if !meta.is_file() {
        return Err(not_regular());
    }

    let file = super::open::source(&path, &meta)?;
    let meta = file.metadata()?;

    Ok((file, meta))
}
