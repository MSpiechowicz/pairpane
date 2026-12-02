//! Opening a file a checksum file lists: `open_listed` finds it below the folder of the checksum file, without ever
//! following a link, and hands back the open file.
//!
//! The walk itself, handle by handle on Unix and name by name on Windows, is [`super::below`].

use std::fs::{File, Metadata};
use std::io;
use std::path::Path;

use crate::listing::platform;

use super::below::{self, Folder};
use super::report::refusal;

/// A file that is gone, told in the words of a checksum check.
pub(super) fn missing(error: io::Error) -> io::Error {
    if error.kind() == io::ErrorKind::NotFound {
        return refusal(io::ErrorKind::NotFound, "the file is missing");
    }

    error
}

fn unreadable_line() -> io::Error {
    refusal(io::ErrorKind::InvalidInput, "this line cannot be read")
}

/// The plain names of `listed` (a path joined by `/`); a line that holds any other name cannot be read.
fn names_of(listed: &str) -> io::Result<Vec<&str>> {
    let names: Vec<&str> = listed.split('/').collect();

    if names.iter().all(|name| platform::is_plain_name(name)) {
        Ok(names)
    } else {
        Err(unreadable_line())
    }
}

/// Opens the regular file `listed` below the folder `base` for reading, with its metadata. A link on the way or at the
/// file, a folder where the file should be and a file where a folder should be are refused with a fixed text.
pub(super) fn open_listed(base: &Path, listed: &str) -> io::Result<(File, Metadata)> {
    let names = names_of(listed)?;

    let folder = below::open_root(base).map_err(missing)?;

    below::open_regular(&folder, &names).map_err(missing)
}

/// Checks that the folder `dir` (names joined with `/`, `""` the folder `base` itself) below `base` can be reached one
/// name at a time with no link and no file on the way. Fails with a fixed text when it cannot.
pub(super) fn check_folder_below(base: &Path, dir: &str) -> io::Result<()> {
    resolve_folder_below(base, dir).map(drop)
}

/// Checks that the folder `dir` below `base` (see [`check_folder_below`]) is, right now, the folder `target`, by identity
/// and not by name: it refuses a link or a file on the way, and a `target` that is a different folder from the one `dir`
/// reaches by names (a link in the path of `target`, say). It does not know which folder the search found its items in:
/// a real folder put in the place of that one after the search passes, as long as `dir` and `target` agree now. Where the
/// check cannot be made the answer is no.
pub(super) fn check_same_folder_below(base: &Path, dir: &str, target: &Path) -> io::Result<()> {
    let folder = resolve_folder_below(base, dir)?;

    if same_folder(&folder, target)? {
        Ok(())
    } else {
        Err(refusal(io::ErrorKind::Other, "it is not the folder that was searched"))
    }
}

fn folder_names(dir: &str) -> io::Result<Vec<&str>> {
    if dir.is_empty() { Ok(Vec::new()) } else { names_of(dir) }
}

fn resolve_folder_below(base: &Path, dir: &str) -> io::Result<Folder> {
    let folder = below::open_root(base).map_err(missing)?;

    below::walk_folders(&folder, &folder_names(dir)?).map_err(missing)
}

#[cfg(unix)]
fn same_folder(folder: &Folder, target: &Path) -> io::Result<bool> {
    // Through std's metadata, whose device number is a u64 on every Unix (a raw `stat` has an i32 on macOS).
    let now = folder.metadata()?;
    let there = std::fs::metadata(target)?;

    Ok(platform::identity(&now).is_some() && platform::identity(&there) == platform::identity(&now))
}

#[cfg(windows)]
fn same_folder(folder: &Folder, target: &Path) -> io::Result<bool> {
    same_file::is_same_file(folder, target)
}
