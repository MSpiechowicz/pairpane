//! The saved connections: the file `sites.json` in the app's settings folder, and [`SiteBook`] that reads and changes it.
//!
//! The file holds the version and one record per connection (see [`SavedSite`]); a password never goes into it (it is in
//! the system keychain, see [`PasswordStore`](crate::PasswordStore)). It is read whole each time, up to
//! [`MAX_SAVED_FILE_BYTES`], and written through a temporary file that is renamed over it, so a crash leaves the old
//! file or the new one. A file that cannot be read as it was written (damaged, a link, not a regular file, too big, or
//! from a newer version) is never changed: [`SiteBook::list`] and every change say so with a fixed text.
//!
//! A [`SiteBook`] has no lock of its own: whoever changes the file holds one around each read-modify-write.

use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use pairpane_core::model::{SavedSite, SitesFileError, read_sites_file, sites_file_bytes};

use crate::error::fail;
use crate::known_hosts::{create_folder, private_file};
use crate::regular::{Opening, open_regular};
use crate::saved_check::{check_normal, invalid, not_known, random_hex, same_name, valid_site_id};

/// The name of the file in the settings folder.
pub const SITES_FILE: &str = "sites.json";

/// The most connections that can be saved.
pub const MAX_SAVED: usize = 200;

/// The longest name of a saved connection, in characters.
pub const MAX_SAVED_NAME_CHARS: usize = 100;

/// The largest the file is read, and written, in bytes.
pub const MAX_SAVED_FILE_BYTES: u64 = 64 * 1024;

/// The saved connections of one file.
#[derive(Debug, Clone)]
pub struct SiteBook {
    file: PathBuf,
}

impl SiteBook {
    /// The book of `file`. Nothing is read or made until it is used; a file that is not there holds no connections.
    pub fn new(file: PathBuf) -> Self {
        Self { file }
    }

    /// Every saved connection, by name (ignoring case) and then by id. `InvalidData` with a fixed text when the file
    /// cannot be used (damaged, or from a newer version); it is not changed.
    pub fn list(&self) -> io::Result<Vec<SavedSite>> {
        let Some(bytes) = self.read_bytes()? else {
            return Ok(Vec::new());
        };
        let sites = read_sites_file(&bytes).map_err(|error| match error {
            SitesFileError::Damaged => damaged(),
            SitesFileError::Newer => newer(),
        })?;

        check_book(&sites)?;

        Ok(sorted(sites))
    }

    /// The connection with `id`: `InvalidInput` for an id that is not one (nothing is read), `NotFound` for one that is
    /// not saved.
    pub fn get(&self, id: &str) -> io::Result<SavedSite> {
        if !valid_site_id(id) {
            return Err(invalid("This saved connection is not known."));
        }

        self.list()?
            .into_iter()
            .find(|site| site.id == id)
            .ok_or_else(not_known)
    }

    /// Saves `site`: replaces the one with its id, or adds it. `InvalidInput` when it is not as [`site_from`] makes it,
    /// when another has its name (ignoring case), when there are [`MAX_SAVED`] already or the file would be larger than
    /// [`MAX_SAVED_FILE_BYTES`]; a file that cannot be used is refused as by [`SiteBook::list`], and one that cannot be
    /// written is `Other` ("could not be saved"). The file is left as it was in every refusal.
    ///
    /// [`site_from`]: crate::site_from
    pub fn put(&self, site: SavedSite) -> io::Result<()> {
        self.write_bytes(&self.bytes_with(site)?)
    }

    /// Whether [`SiteBook::put`] of `site` would be taken, writing nothing: every refusal of it but a failed write. A
    /// caller that must do something it cannot undo before the put (remove a saved password) asks this first.
    pub fn check_put(&self, site: &SavedSite) -> io::Result<()> {
        self.bytes_with(site.clone()).map(|_| ())
    }

    /// The bytes of the file with `site` put in, or why it may not be.
    fn bytes_with(&self, site: SavedSite) -> io::Result<Vec<u8>> {
        check_normal(&site)?;

        let mut sites = self.list()?;

        if sites.iter().any(|other| other.id != site.id && same_name(other, &site)) {
            return Err(invalid("A saved connection with this name exists already."));
        }

        match sites.iter().position(|other| other.id == site.id) {
            Some(index) => sites[index] = site,
            None if sites.len() >= MAX_SAVED => {
                return Err(invalid("There are 200 saved connections; forget one first."));
            }
            None => sites.push(site),
        }

        file_bytes(&sorted(sites))
    }

    /// Forgets the connection with `id`: `InvalidInput` for an id that is not one, `NotFound` for one that is not saved;
    /// a file that cannot be used is refused as by [`SiteBook::put`].
    pub fn remove(&self, id: &str) -> io::Result<()> {
        if !valid_site_id(id) {
            return Err(invalid("This saved connection is not known."));
        }

        let mut sites = self.list()?;
        let before = sites.len();

        sites.retain(|site| site.id != id);

        if sites.len() == before {
            return Err(not_known());
        }

        self.write(sites)
    }

    /// The bytes of the file, or `None` when it is not there. Anything that is not a regular file (a link, a pipe, a
    /// folder), too big or unreadable is a damaged file: it is not opened past what is looked at, and never waited for.
    fn read_bytes(&self) -> io::Result<Option<Vec<u8>>> {
        match fs::symlink_metadata(&self.file) {
            Ok(metadata) if metadata.file_type().is_file() => {}
            Ok(_) => return Err(damaged()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(damaged()),
        }

        let file = match open_regular(&self.file) {
            Ok(file) => file,
            Err(Opening::Missing) => return Ok(None),
            Err(_) => return Err(damaged()),
        };
        let mut bytes = Vec::new();

        file.take(MAX_SAVED_FILE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| damaged())?;

        if bytes.len() as u64 > MAX_SAVED_FILE_BYTES {
            return Err(damaged());
        }

        Ok(Some(bytes))
    }

    fn write(&self, sites: Vec<SavedSite>) -> io::Result<()> {
        self.write_bytes(&file_bytes(&sites)?)
    }

    /// Writes `bytes` over the file, all or nothing.
    fn write_bytes(&self, bytes: &[u8]) -> io::Result<()> {
        write_atomic(&self.file, bytes).map_err(|error| {
            // The kind only: the error may name the folder.
            tracing::warn!(kind = ?error.kind(), "the saved connections could not be written");

            save_failed()
        })
    }
}

/// The bytes of a file holding `sites`, or why it would be too large.
fn file_bytes(sites: &[SavedSite]) -> io::Result<Vec<u8>> {
    let bytes = sites_file_bytes(sites).map_err(|_| save_failed())?;

    if bytes.len() as u64 > MAX_SAVED_FILE_BYTES {
        return Err(invalid(
            "The saved connections would not fit in their file; forget some first.",
        ));
    }

    Ok(bytes)
}

/// Every record is as the app makes it, the ids and the names (ignoring case) are all different, and there are not too
/// many: otherwise the file is damaged.
fn check_book(sites: &[SavedSite]) -> io::Result<()> {
    if sites.len() > MAX_SAVED {
        return Err(damaged());
    }

    let mut ids = HashSet::new();
    let mut names = HashSet::new();

    for site in sites {
        check_normal(site).map_err(|_| damaged())?;

        if !ids.insert(site.id.as_str()) || !names.insert(site.name.to_lowercase()) {
            return Err(damaged());
        }
    }

    Ok(())
}

fn sorted(mut sites: Vec<SavedSite>) -> Vec<SavedSite> {
    sites.sort_by_cached_key(|site| (site.name.to_lowercase(), site.id.clone()));

    sites
}

fn damaged() -> io::Error {
    fail(
        io::ErrorKind::InvalidData,
        "The saved connections could not be read (sites.json in the settings folder is damaged), so they cannot be \
         changed. Move the file away to start again.",
    )
}

fn newer() -> io::Error {
    fail(
        io::ErrorKind::InvalidData,
        "The saved connections were written by a newer version of Pairpane, so they cannot be changed here.",
    )
}

fn save_failed() -> io::Error {
    fail(io::ErrorKind::Other, "The saved connections could not be saved.")
}

/// Writes `bytes` to `file` so that a crash leaves the old file or the new one: to a temporary file of the same folder
/// (made fresh, mode 0600 on Unix, flushed to disk), which is renamed over it. The folder is made when it is missing
/// (private to the user on Unix). The temporary files that a crash left are removed first, and this one when it fails.
fn write_atomic(file: &Path, bytes: &[u8]) -> io::Result<()> {
    let folder = file
        .parent()
        .filter(|folder| !folder.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let name = file
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(save_failed)?;

    create_folder(folder)?;
    remove_stale_temps(folder, name);

    let temp = folder.join(format!(".{name}.tmp-{}", random_hex(8)?));
    let mut options = OpenOptions::new();

    options.write(true).create_new(true);
    private_file(&mut options);

    let mut out = options.open(&temp)?;
    let written = out.write_all(bytes).and_then(|()| out.sync_all());

    drop(out);

    let done = written.and_then(|()| fs::rename(&temp, file));

    if done.is_err() {
        let _ = fs::remove_file(&temp);
    }

    done?;
    sync_folder(folder);

    Ok(())
}

/// Removes the temporary files of `name` that a write that crashed left. Only one write is made at a time.
fn remove_stale_temps(folder: &Path, name: &str) {
    let prefix = format!(".{name}.tmp-");
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };

    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy().starts_with(&prefix) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Makes the rename last, as far as the system lets it.
#[cfg(unix)]
fn sync_folder(folder: &Path) {
    if let Ok(folder) = fs::File::open(folder) {
        let _ = folder.sync_all();
    }
}

#[cfg(not(unix))]
fn sync_folder(_folder: &Path) {}
