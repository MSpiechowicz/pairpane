//! Reading a file of the server back: what a read-back hashes, and what a view or an editor takes in. Both read the same way:
//! a bounded number of bytes, in chunks, with a call between them for the caller's own checks (a cancel, a pause, progress).

use std::io::{self, Write};
use std::sync::atomic::AtomicBool;

use crate::vfs::{RemoteFs, RemotePath, RemoteReader};

use super::super::report::refusal;
use super::Source;

/// Bytes asked of the server in one read.
const READ_BACK: usize = 256 * 1024;

/// Reads the file `reader` holds into `into`, at most `most` bytes and one byte more, to find out whether there is more
/// (so it returns `most + 1` for a file that is larger). `between` is called before each read; its failure ends the read with
/// that error. A cancel (`cancel`) interrupts a read of the server.
pub(super) fn pump_from_server(
    reader: &mut dyn RemoteReader,
    cancel: &AtomicBool,
    most: u64,
    into: &mut dyn Write,
    between: &mut dyn FnMut() -> io::Result<()>,
) -> io::Result<u64> {
    let mut source = Source { reader, cancel };
    let mut buffer = vec![0_u8; READ_BACK];
    let limit = most.saturating_add(1);
    let mut got = 0_u64;

    while got < limit {
        between()?;

        let want = usize::try_from(limit - got).map_or(READ_BACK, |left| left.min(READ_BACK));
        let count = io::Read::read(&mut source, &mut buffer[..want])?;

        if count == 0 {
            break;
        }

        into.write_all(&buffer[..count])?;
        got += count as u64;
    }

    Ok(got)
}

/// What an upload says of a file that the server holds in less (or more) bytes than the file it was made from.
pub(super) const NOT_AS_LARGE_AS_HERE: &str = "the file on the server is not as large as the file here";

/// The BLAKE3 hash of the file `path` of the server, which must be `size` bytes, or this fails with `not_whole` as its text
/// (each caller says it in its own words). `between` is as in [`pump_from_server`].
pub(super) fn hash_of(
    fs: &dyn RemoteFs,
    path: &RemotePath,
    (size, not_whole): (u64, &'static str),
    cancel: &AtomicBool,
    between: &mut dyn FnMut() -> io::Result<()>,
) -> io::Result<blake3::Hash> {
    let mut reader = fs.open_read(path)?;
    let mut hasher = blake3::Hasher::new();
    let got = pump_from_server(&mut *reader, cancel, size, &mut hasher, between)?;

    if got != size {
        return Err(refusal(io::ErrorKind::InvalidData, not_whole));
    }

    Ok(hasher.finalize())
}
