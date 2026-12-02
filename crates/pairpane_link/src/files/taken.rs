//! The entries of a listing from a device, as far as they are taken. The device is not trusted: it can send names of any
//! length, any number of entries and pages with nothing in them, so what is kept and what is received are both capped
//! (the same rules as the listing of an SFTP or FTP server, see `pairpane_remote`).

use std::io;

use pairpane_core::vfs::{RemoteEntry, is_remote_name};

use super::error::{too_large, too_many};
use super::proto::WireEntry;

/// The longest name taken (a file system's own limit is 255 bytes; this leaves room for any encoding of it). A longer
/// name is left out of the listing.
pub(super) const MAX_NAME: usize = 1024;

/// The most bytes of names one listing may bring, the ones left out counted too.
pub(super) const MAX_NAME_BYTES: usize = 64 * 1024 * 1024;

/// The most entries of a folder that are received, the ones left out and the empty pages counted too.
pub(super) const MAX_ENTRIES: usize = 1_000_000;

/// How much of a listing is taken.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Caps {
    pub(crate) entries: usize,
    pub(crate) name_bytes: usize,
}

impl Default for Caps {
    fn default() -> Self {
        Self {
            entries: MAX_ENTRIES,
            name_bytes: MAX_NAME_BYTES,
        }
    }
}

/// The entries of a listing so far.
pub(super) struct Taken {
    entries: Vec<RemoteEntry>,
    /// What came, whether it was kept or not: an empty page is counted as one, so a device cannot send them for ever.
    received: usize,
    bytes: usize,
    caps: Caps,
}

impl Taken {
    pub(super) fn new(caps: Caps) -> Self {
        Self {
            entries: Vec::new(),
            received: 0,
            bytes: 0,
            caps,
        }
    }

    /// Takes a page. A name that is not one plain name, or is longer than [`MAX_NAME`], is left out. An error when more
    /// came than the caps allow.
    pub(super) fn page(&mut self, page: Vec<WireEntry>) -> io::Result<()> {
        self.received = self.received.saturating_add(page.len().max(1));
        if self.received > self.caps.entries {
            return Err(too_many());
        }

        for entry in page {
            self.bytes = self.bytes.saturating_add(entry.name.len());
            if self.bytes > self.caps.name_bytes {
                return Err(too_large());
            }

            if entry.name.len() > MAX_NAME || !is_remote_name(&entry.name) {
                continue;
            }

            self.entries.push(RemoteEntry {
                name: entry.name,
                meta: entry.meta.into(),
            });
        }

        Ok(())
    }

    pub(super) fn into_entries(self) -> Vec<RemoteEntry> {
        self.entries
    }
}
