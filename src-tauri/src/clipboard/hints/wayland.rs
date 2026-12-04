//! Wayland (the data-control protocol, through `wl-clipboard-rs`, the crate `arboard` builds on): what the compositor says
//! the clipboard offers. There is no change number on Wayland, so [`mime_types`] is all the concealment needs and a
//! change is found by the app hashing what it reads (see `watch.rs`): the text by [`text_key`], a picture by
//! [`image_key`] and formatted text that has no text beside it by [`html_key`], which only count and hash the bytes on
//! offer and decode nothing. Every call is a safe function of the crate
//! (`paste::get_mime_types` and `paste::get_contents`) or of `rustix` (`event::poll`).
//!
//! Each call connects to the compositor anew: the crate has no connection to keep.
//!
//! The bytes of a content come from the program that owns the clipboard through a pipe, and a program that holds the
//! clipboard and never writes (or never ends) would block a plain read for ever, and with it the clipboard thread (which
//! writes what devices send). So the reads here wait for the pipe to be readable for [`READ_WAIT`] in all, and read at
//! most a cap. What the app reads by `arboard` once a change is found (the text, in `read::take`) has neither: that is the
//! library's own read, and the one that is left of it.

use std::io::Read;
use std::os::fd::AsFd;
use std::time::{Duration, Instant};

use rustix::event::{Nsecs, PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use wl_clipboard_rs::paste::{ClipboardType, Error, MimeType, Seat, get_contents, get_mime_types};

use super::Unreached;
use super::names::of_bytes;
use crate::clipboard::backend::{Keyed, TEXT_CAP};
use crate::clipboard::echo;
use crate::clipboard::watch::MAX_PNG;

/// The longest that the owner of the clipboard is waited for to give what it offers.
const READ_WAIT: Duration = Duration::from_secs(1);

/// The most bytes of the list of addresses that is read: a list of files is a few kilobytes, and one over this is not counted.
pub const URI_CAP: u64 = 1024 * 1024;

/// The types the clipboard offers; none for a clipboard that is empty.
pub fn mime_types() -> Result<Vec<String>, Unreached> {
    match get_mime_types(ClipboardType::Regular, Seat::Unspecified) {
        Ok(types) => Ok(types.into_iter().collect()),
        Err(Error::ClipboardEmpty | Error::NoMimeType) => Ok(Vec::new()),
        Err(_) => Err(Unreached),
    }
}

/// The text the clipboard offers, hashed as the app hashes a text it has read (see `echo.rs`), read up to [`TEXT_CAP`] and one
/// byte more, which tells it is over: its hash is then of its first bytes only. `None` for no text (or bytes that are not
/// text, as `arboard` finds them).
pub fn text_key() -> Result<Option<Keyed>, Unreached> {
    keyed_text(MimeType::Text)
}

/// The same for the formatted text (`text/html`) that the clipboard offers: the app finds a clipboard that has no text beside
/// it by this. Read within the same deadline and cap as the text, so it is never the library's read that finds it.
pub fn html_key() -> Result<Option<Keyed>, Unreached> {
    keyed_text(MimeType::Specific("text/html"))
}

fn keyed_text(mime: MimeType<'_>) -> Result<Option<Keyed>, Unreached> {
    let Some(bytes) = offered(mime, TEXT_CAP + 1)? else {
        return Ok(None);
    };
    let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);

    if len > TEXT_CAP {
        return Ok(Some(Keyed {
            hash: of_bytes(&bytes),
            over: true,
            bytes: len,
        }));
    }

    Ok(String::from_utf8(bytes).ok().map(|text| Keyed {
        hash: echo::text(&text),
        over: false,
        bytes: len,
    }))
}

/// A hash of the PNG that the clipboard offers, read up to what the sync sends and one byte more, which tells it is over (its
/// hash is then of its first bytes, which is enough to tell it from the one before); `None` when it offers none. Never
/// decoded: a picture that is over is neither read by the library nor asked about.
pub fn image_key() -> Result<Option<Keyed>, Unreached> {
    let Some(bytes) = offered(MimeType::Specific("image/png"), MAX_PNG + 1)? else {
        return Ok(None);
    };

    let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);

    Ok(Some(Keyed {
        hash: of_bytes(&bytes),
        over: len > MAX_PNG,
        bytes: len,
    }))
}

/// The list of addresses (`text/uri-list`) that the clipboard offers, read within the same deadline as the others, up to
/// [`URI_CAP`]; `None` when it offers none, or one that is over the cap (it is not read to its end, and is not counted).
pub fn uri_list() -> Result<Option<Vec<u8>>, Unreached> {
    let list = offered(MimeType::Specific("text/uri-list"), URI_CAP + 1)?;

    Ok(list.filter(|list| u64::try_from(list.len()).is_ok_and(|len| len <= URI_CAP)))
}

/// What the clipboard offers as `mime`, up to `cap` bytes; `None` when it offers nothing in that form or an empty one.
fn offered(mime: MimeType<'_>, cap: u64) -> Result<Option<Vec<u8>>, Unreached> {
    let (mut reader, _) = match get_contents(ClipboardType::Regular, Seat::Unspecified, mime) {
        Ok(contents) => contents,
        Err(Error::ClipboardEmpty | Error::NoMimeType) => return Ok(None),
        Err(_) => return Err(Unreached),
    };
    let bytes = read_within(&mut reader, cap, READ_WAIT)?;

    Ok(Some(bytes).filter(|bytes| !bytes.is_empty()))
}

/// Reads `reader` to its end or up to `cap` bytes, whichever is first, and gives up when `wait` has passed without that:
/// each read is made only once the pipe is readable (it has bytes, or its writer is gone), so it never blocks.
fn read_within(reader: &mut (impl Read + AsFd), cap: u64, wait: Duration) -> Result<Vec<u8>, Unreached> {
    let deadline = Instant::now() + wait;
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 64 * 1024];

    while u64::try_from(bytes.len()).is_ok_and(|len| len < cap) {
        let left = deadline.checked_duration_since(Instant::now()).ok_or(Unreached)?;
        #[allow(
            clippy::unnecessary_fallible_conversions,
            reason = "`Nsecs` is a `c_long`, which holds 32 bits on some targets"
        )]
        let timeout = Timespec {
            tv_sec: i64::try_from(left.as_secs()).unwrap_or(i64::MAX),
            tv_nsec: Nsecs::try_from(left.subsec_nanos()).unwrap_or(0),
        };

        let mut fds = [PollFd::new(&*reader, PollFlags::IN)];
        match poll(&mut fds, Some(&timeout)) {
            Ok(0) => return Err(Unreached),
            Ok(_) => {}
            Err(Errno::INTR) => continue,
            Err(_) => return Err(Unreached),
        }

        let room = usize::try_from(cap - u64::try_from(bytes.len()).unwrap_or(cap)).unwrap_or(usize::MAX);
        let want = room.min(chunk.len());

        match reader.read(&mut chunk[..want]) {
            Ok(0) => break,
            Ok(read) => bytes.extend_from_slice(&chunk[..read]),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return Err(Unreached),
        }
    }

    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::os::unix::net::UnixStream;

    use super::*;

    #[test]
    fn an_owner_that_never_writes_is_given_up_on() {
        let (mut reader, _owner) = UnixStream::pair().expect("a pipe");

        let started = Instant::now();
        let read = read_within(&mut reader, 1024, Duration::from_millis(100));

        assert!(read.is_err());
        assert!(started.elapsed() < Duration::from_secs(2), "it did not block");
    }

    #[test]
    fn an_owner_that_stops_in_the_middle_is_given_up_on() {
        let (mut reader, mut owner) = UnixStream::pair().expect("a pipe");
        owner.write_all(b"half").expect("written");

        let read = read_within(&mut reader, 1024, Duration::from_millis(100));

        assert!(read.is_err(), "no end, and no more bytes either");
    }

    #[test]
    fn what_the_owner_writes_is_read_to_its_end() {
        let (mut reader, mut owner) = UnixStream::pair().expect("a pipe");
        owner.write_all(b"hello").expect("written");
        drop(owner);

        assert_eq!(read_within(&mut reader, 1024, READ_WAIT).expect("read"), b"hello");
    }

    #[test]
    fn what_is_over_the_cap_is_not_read() {
        let (mut reader, mut owner) = UnixStream::pair().expect("a pipe");
        owner.write_all(&[7; 100]).expect("written");

        // The owner is still there, with more to say: the cap ends the read and not the deadline.
        let read = read_within(&mut reader, 10, READ_WAIT).expect("read");

        assert_eq!(read, [7; 10]);
    }
}
