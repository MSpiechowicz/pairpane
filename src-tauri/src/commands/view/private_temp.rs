//! The private temporary folder a file is copied into to be viewed (`archive_view_open`, `remote_view_open`).
//!
//! The viewer reads a file at offsets, so an entry of an archive or a file of a server is copied first, into a file of a
//! private folder (`pairpane-view-<random>` in the system's temporary folder, mode 0700 on Unix, the file created new with
//! mode 0600), opened as a session like `view_open` does, and deleted at once: the session keeps the open handle, so nothing
//! of it stays on the disk once it is open. On Windows a file that cannot be deleted while it is open is left, and the sweep
//! ([`sweep`], at start-up and on exit) removes it later. A copy that would leave the temporary volume with less than the
//! reserve ([`MIN_FREE_RESERVE`]) is refused ([`has_room`]).

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use pairpane_core::archive::MIN_FREE_RESERVE;
use pairpane_core::view::refusal;

#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};

/// The start of the name of every temporary folder this makes (and the sweep removes).
pub(super) const PREFIX: &str = "pairpane-view-";

/// Whether a temporary volume with `free` bytes (`None`: the system does not tell) can take `size` bytes and still keep
/// [`MIN_FREE_RESERVE`].
pub(super) fn has_room(free: Option<u64>, size: u64) -> bool {
    free.is_none_or(|free| free >= size.saturating_add(MIN_FREE_RESERVE))
}

/// A private temporary folder and the file in it, both removed when it is dropped (a failure to remove them, which can
/// happen on Windows while the file is open, is left to the sweep).
pub(super) struct Scratch {
    pub(super) folder: PathBuf,
    file: PathBuf,
}

impl Scratch {
    /// Makes the folder, which nobody else can enter, for a file called `name`.
    pub(super) fn create(name: &str) -> io::Result<Self> {
        let folder = std::env::temp_dir().join(format!("{PREFIX}{}", random_hex()?));
        private_folder(&folder)?;

        Ok(Self {
            file: folder.join(name),
            folder,
        })
    }

    /// Creates the file, new and private, for writing.
    pub(super) fn open_file(&self) -> io::Result<File> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);

        options.open(&self.file)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let file = fs::remove_file(&self.file);
        let folder = fs::remove_dir(&self.folder);

        let gone = |result: &io::Result<()>| result.is_ok() || is_missing(result);
        if !(gone(&file) && gone(&folder)) {
            tracing::warn!("a temporary file of the viewer was left; it is removed at the next start");
        }
    }
}

fn is_missing(result: &io::Result<()>) -> bool {
    result
        .as_ref()
        .err()
        .is_some_and(|error| error.kind() == io::ErrorKind::NotFound)
}

/// 128 random bits as hex.
fn random_hex() -> io::Result<String> {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| refusal(io::ErrorKind::Other, "no temporary file can be made"))?;

    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Creates the folder `path`, which must not exist yet, for its owner alone.
pub(super) fn private_folder(path: &Path) -> io::Result<()> {
    #[cfg_attr(not(unix), expect(unused_mut, reason = "only Unix sets a mode on the builder"))]
    let mut builder = DirBuilder::new();
    #[cfg(unix)]
    builder.mode(0o700);

    builder.create(path)
}

/// Removes the temporary folders of the viewer that an earlier run (or this one) left: the folders named
/// `pairpane-view-…` in the temporary folder that are real folders (never a link) and, on Unix, ours. Run at
/// start-up and on exit, off the UI's way.
pub fn sweep() {
    sweep_in(&std::env::temp_dir());
}

/// [`sweep`] of the folder `temp`.
pub(super) fn sweep_in(temp: &Path) {
    let Ok(listing) = fs::read_dir(temp) else {
        return;
    };
    let owner = owner(temp);

    for entry in listing.flatten() {
        let named = entry.file_name().to_str().is_some_and(|name| name.starts_with(PREFIX));
        if !named {
            continue;
        }

        let Ok(seen) = fs::symlink_metadata(entry.path()) else {
            continue;
        };
        if seen.is_dir() && is_ours(&seen, owner) {
            fs::remove_dir_all(entry.path()).ok();
        }
    }
}

/// Who we are, as the owner of a folder we make: the system tells no other way without `unsafe`.
#[cfg(unix)]
fn owner(temp: &Path) -> Option<u32> {
    let probe = temp.join(format!("pairpane-owner-{}", random_hex().ok()?));
    private_folder(&probe).ok()?;
    let uid = fs::symlink_metadata(&probe).ok().map(|seen| seen.uid());
    fs::remove_dir(&probe).ok();

    uid
}

#[cfg(unix)]
fn is_ours(seen: &fs::Metadata, owner: Option<u32>) -> bool {
    owner.is_some_and(|uid| seen.uid() == uid)
}

/// The temporary folder of a Windows user is that user's own.
#[cfg(not(unix))]
fn owner(_temp: &Path) -> Option<u32> {
    None
}

#[cfg(not(unix))]
fn is_ours(_seen: &fs::Metadata, _owner: Option<u32>) -> bool {
    true
}
