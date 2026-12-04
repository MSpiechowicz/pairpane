//! The open file of a viewer session: reads at offsets through the handle, never through a shared position.

use std::fmt;
use std::fs::File;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::archive::ReadAt;

use super::{MAX_READ, cancelled, refusal};

#[cfg(unix)]
use std::os::unix::fs::FileExt;
#[cfg(windows)]
use std::os::windows::fs::FileExt;

/// Where the bytes of a [`ViewFile`] come from.
enum Source {
    /// A file on disk, read through its handle.
    Disk(File),
    /// Bytes held in memory: what a viewer plugin made of a file (its text, or its picture), which is then read like
    /// any other file. It never changes, so its size is fixed.
    Memory(Box<[u8]>),
}

/// A file opened for reading, or bytes held in memory that are read the same way. Many threads may read it at once
/// (`read_at` takes `&self` and uses no shared position), so a session shares one through an `Arc`.
pub struct ViewFile {
    source: Source,
}

impl fmt::Debug for ViewFile {
    /// The kind of source and the size only: the bytes of a file are never printed.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.source {
            Source::Disk(file) => f.debug_struct("ViewFile").field("file", file).finish(),
            Source::Memory(bytes) => f.debug_struct("ViewFile").field("memory_len", &bytes.len()).finish(),
        }
    }
}

impl ViewFile {
    pub(super) fn new(file: File) -> Self {
        Self {
            source: Source::Disk(file),
        }
    }

    /// A file that is `bytes` held in memory. It reads, is searched and is shown as a file of that content would be;
    /// there is no file on disk and nothing to rename or delete.
    #[must_use]
    pub fn from_bytes(bytes: Vec<u8>) -> Self {
        Self {
            source: Source::Memory(bytes.into_boxed_slice()),
        }
    }

    /// The size now, asked of the system each time (the file may grow or shrink while it is open).
    pub fn size(&self) -> io::Result<u64> {
        match &self.source {
            Source::Disk(file) => Ok(file.metadata()?.len()),
            Source::Memory(bytes) => Ok(bytes.len() as u64),
        }
    }

    /// Up to `len` bytes at `offset` (at most [`MAX_READ`]; more is refused). Fewer come back at the end of the file,
    /// none at or past it.
    pub fn read_at(&self, offset: u64, len: usize) -> io::Result<Vec<u8>> {
        if len > MAX_READ {
            return Err(refusal(io::ErrorKind::InvalidInput, "the read is too long"));
        }

        self.read_chunk(offset, len)
    }

    /// The whole file, read in pieces of at most [`MAX_READ`], with the cancel flag looked at before each (then
    /// `Interrupted`). A file over `cap` is refused before anything is read, with the error `over` makes. A file that
    /// shrinks while it is read gives what is left.
    pub fn read_whole(&self, cap: u64, over: fn() -> io::Error, cancel: &AtomicBool) -> io::Result<Vec<u8>> {
        let size = self.size()?;
        if size > cap {
            return Err(over());
        }

        let size = usize::try_from(size).map_err(|_| over())?;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(size).map_err(|_| over())?;

        while bytes.len() < size {
            if cancel.load(Ordering::Relaxed) {
                return Err(cancelled());
            }

            let want = (size - bytes.len()).min(MAX_READ);
            let piece = self.read_at(bytes.len() as u64, want)?;
            if piece.is_empty() {
                break;
            }

            bytes.extend_from_slice(&piece);
        }

        Ok(bytes)
    }

    fn read_some(&self, buffer: &mut [u8], offset: u64) -> io::Result<usize> {
        match &self.source {
            Source::Disk(file) => read_disk(file, buffer, offset),
            Source::Memory(bytes) => Ok(read_memory(bytes, buffer, offset)),
        }
    }
}

#[cfg(unix)]
fn read_disk(file: &File, buffer: &mut [u8], offset: u64) -> io::Result<usize> {
    FileExt::read_at(file, buffer, offset)
}

#[cfg(windows)]
fn read_disk(file: &File, buffer: &mut [u8], offset: u64) -> io::Result<usize> {
    file.seek_read(buffer, offset)
}

/// Copies what lies at `offset` of `bytes` into `buffer`: as much as fits, nothing at or past the end.
fn read_memory(bytes: &[u8], buffer: &mut [u8], offset: u64) -> usize {
    let Some(rest) = usize::try_from(offset).ok().and_then(|start| bytes.get(start..)) else {
        return 0;
    };

    let count = rest.len().min(buffer.len());
    buffer[..count].copy_from_slice(&rest[..count]);

    count
}

impl ReadAt for ViewFile {
    fn size(&self) -> io::Result<u64> {
        ViewFile::size(self)
    }

    fn read_at(&self, buffer: &mut [u8], offset: u64) -> io::Result<usize> {
        self.read_some(buffer, offset)
    }
}
