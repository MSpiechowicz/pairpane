//! A listing read from a data connection, line by line, within [`Limits`].
//!
//! The server is not trusted: it may send a line without end, a name that is not text, a million entries or bytes without
//! end. A line longer than [`Limits::line`] is skipped to its end (and counted), a line that is not UTF-8 or not an entry is
//! skipped, a name that could not be used (a slash, a NUL or a line break in it) is left out, and a listing that takes more
//! than its limits is refused. Nothing waits longer than [`Reading::wait`] for one read, a cancel is looked at
//! before every read (and the waits for data are short, see [`poll`]), and the caller puts a limit on the clock on the whole listing ([`Limits::listing_time`]; see
//! [`watch`](super::watch)): a server that sends a byte per read is not stopped by the limit of a read.

use std::collections::HashMap;
use std::io::{self, Read};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use pairpane_core::vfs::{MAX_REMOTE_PATH, RemoteEntry, RemoteKind};

use super::error::from_io;
use super::mlsx::{self, Parsed};
use super::{Limits, ls, poll};
use crate::error::{cancelled, fail};
use crate::names::Collected;

/// How much is read at a time.
const CHUNK: usize = 16 * 1024;

/// How a server writes a listing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Format {
    /// `MLSD`: facts and a name.
    Machine,
    /// `LIST`: what `ls -l` prints, or the DOS form.
    Unix,
}

impl Format {
    fn parse(self, line: &str) -> Option<Parsed> {
        match self {
            Self::Machine => mlsx::parse(line),
            Self::Unix => ls::parse(line),
        }
    }
}

/// How a listing is read.
pub(super) struct Reading<'a> {
    pub(super) format: Format,
    pub(super) limits: Limits,
    pub(super) cancel: &'a AtomicBool,
    /// How long a read may wait for the server to send more (see [`poll`]).
    pub(super) wait: Duration,
    /// Keep where a link leads (for a caller that asks).
    pub(super) targets: bool,
    /// A TLS stream that ends without its closing message is a stream that ended, as many servers close a data connection
    /// without one (see [`read`]).
    pub(super) secure: bool,
}

/// What a listing holds.
#[derive(Debug, Default)]
pub(super) struct Listing {
    pub(super) entries: Vec<RemoteEntry>,
    /// Where each link leads, for the ones the server said.
    pub(super) targets: HashMap<String, String>,
}

/// Whether `name` can be an entry of a folder as we use it: one plain name that a command can carry.
fn usable(name: &str) -> bool {
    !name.is_empty() && !name.contains(['/', '\0', '\r', '\n'])
}

/// The lines of a stream of chunks, with a limit on the length of one.
struct Lines {
    line: Vec<u8>,
    limit: usize,
    /// The rest of a line that was too long is being skipped.
    skipping: bool,
}

impl Lines {
    fn new(limit: usize) -> Self {
        Self {
            line: Vec::new(),
            limit,
            skipping: false,
        }
    }

    /// Hands every line that `chunk` completes to `each`.
    fn feed(&mut self, chunk: &[u8], each: &mut impl FnMut(&str) -> io::Result<()>) -> io::Result<()> {
        let mut rest = chunk;

        while !rest.is_empty() {
            let end = rest.iter().position(|&byte| byte == b'\n');
            let part = &rest[..end.unwrap_or(rest.len())];

            if !self.skipping {
                if self.line.len() + part.len() > self.limit {
                    self.skipping = true;
                    self.line.clear();
                } else {
                    self.line.extend_from_slice(part);
                }
            }

            let Some(end) = end else {
                break;
            };

            self.finish(each)?;
            rest = &rest[end + 1..];
        }

        Ok(())
    }

    /// The line that ends here, if it was not skipped, goes to `each`; the next line starts.
    fn finish(&mut self, each: &mut impl FnMut(&str) -> io::Result<()>) -> io::Result<()> {
        let skipped = std::mem::take(&mut self.skipping);
        let line = std::mem::take(&mut self.line);

        if skipped {
            return Ok(());
        }

        let line = line.strip_suffix(b"\r").unwrap_or(&line);

        match std::str::from_utf8(line) {
            Ok(text) if !text.is_empty() => each(text),
            _ => Ok(()),
        }
    }
}

/// Reads a listing from `source` until it ends.
///
/// A secure stream that ends without its closing message (`close_notify`) is taken as ended, though that is also what a
/// stream cut by someone on the way looks like: many servers close the data connection without the message, and refusing
/// those would refuse their listings. So a listing's completeness rests on the server's `226` after it (read by the
/// caller, which fails the listing on anything else), not on the end of the stream; an attacker who can cut the stream and
/// also forge the reply of the (encrypted) control connection is not in the threat model of FTPS, and a listing is only a
/// view. For a file the contents are protected by the exact size the core checks (see [`reader`](super::reader)).
///
/// # Errors
///
/// `Other` when the listing takes more than a limit; `Interrupted` once `cancel` is set (a read that waits for the server
/// notices it within a moment); `TimedOut`, a lost connection or a TLS failure as the socket says (see [`from_io`]).
pub(super) fn read(source: &mut impl Read, how: &Reading<'_>) -> io::Result<Listing> {
    let limits = how.limits;
    let mut collected = Collected::new(limits.name_bytes);
    let mut targets = HashMap::new();
    let mut lines = Lines::new(limits.line);
    let mut total = 0_u64;
    let mut buffer = vec![0_u8; CHUNK];
    let mut take = |line: &str| -> io::Result<()> {
        let Some(parsed) = how.format.parse(line) else {
            return Ok(());
        };

        if parsed.dots || !usable(&parsed.name) {
            return Ok(());
        }

        let kept = collected.len();

        collected.add(parsed.name.clone(), parsed.meta())?;

        if collected.len() == kept {
            return Ok(());
        }

        if collected.len() > limits.entries {
            return Err(fail(io::ErrorKind::Other, "the folder has too many entries"));
        }

        if how.targets
            && parsed.kind == RemoteKind::Link
            && let Some(target) = parsed.target.filter(|target| target.len() <= MAX_REMOTE_PATH)
        {
            // Where a link leads is held like a name: it counts in the same total.
            collected.charge(target.len())?;
            targets.insert(parsed.name, target);
        }

        Ok(())
    };

    loop {
        let count = match poll::read(source, &mut buffer, how.cancel, how.wait) {
            Ok(0) => break,
            Ok(count) => count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => return Err(cancelled()),
            Err(error) if how.secure && error.kind() == io::ErrorKind::UnexpectedEof => break,
            Err(error) => return Err(from_io(&error)),
        };

        total += count as u64;

        if total > limits.listing {
            return Err(fail(io::ErrorKind::Other, "the folder is too large to list"));
        }

        lines.feed(&buffer[..count], &mut take)?;
    }

    // The last line has no line break.
    lines.finish(&mut take)?;

    Ok(Listing {
        entries: collected.into_entries(),
        targets,
    })
}
