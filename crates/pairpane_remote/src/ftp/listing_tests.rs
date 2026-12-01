use std::io::{self, Cursor, Read};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use pairpane_core::vfs::RemoteKind;
use pretty_assertions::assert_eq;

use super::Limits;
use super::error::from_io;
use super::listing::{Format, Reading, read};

fn how(format: Format, limits: Limits, cancel: &AtomicBool) -> Reading<'_> {
    Reading {
        format,
        limits,
        cancel,
        wait: Duration::from_secs(5),
        targets: true,
        secure: false,
    }
}

fn names(listing: &super::listing::Listing) -> Vec<&str> {
    listing.entries.iter().map(|entry| entry.name.as_str()).collect()
}

fn run(format: Format, limits: Limits, bytes: &[u8]) -> io::Result<super::listing::Listing> {
    let never = AtomicBool::new(false);

    read(&mut Cursor::new(bytes.to_vec()), &how(format, limits, &never))
}

fn small() -> Limits {
    Limits {
        line: 64,
        ..Limits::STANDARD
    }
}

#[test]
fn a_machine_listing_is_read_with_its_links_and_without_the_folder_itself() {
    let text = "type=cdir;modify=20240101000000; .\r\n\
                type=pdir; ..\r\n\
                type=file;size=5;modify=20240101000000.5;UNIX.mode=0600; a b.txt\r\n\
                type=dir; sub\r\n\
                type=OS.unix=slink:/etc/x;size=4; ln\r\n";
    let listing = run(Format::Machine, Limits::STANDARD, text.as_bytes()).expect("a listing");

    assert_eq!(names(&listing), ["a b.txt", "sub", "ln"]);
    assert_eq!(listing.entries[0].meta.kind, RemoteKind::File);
    assert_eq!(listing.entries[0].meta.size, 5);
    assert_eq!(listing.entries[0].meta.modified_ms, Some(1_704_067_200_500));
    assert_eq!(listing.targets.get("ln").map(String::as_str), Some("/etc/x"));
    assert_eq!(listing.targets.len(), 1);
}

#[test]
fn a_unix_listing_is_read_and_the_total_line_is_skipped() {
    let text = "total 3\n\
                -rw-r--r-- 1 u g 12 Nov 5 2018 one\n\
                drwxr-xr-x 2 u g 4096 Nov 5 2018 two words\n\
                lrwxrwxrwx 1 u g 3 Nov 5 2018 three -> one\n";
    let listing = run(Format::Unix, Limits::STANDARD, text.as_bytes()).expect("a listing");

    assert_eq!(names(&listing), ["one", "two words", "three"]);
    assert_eq!(listing.targets.get("three").map(String::as_str), Some("one"));
}

#[test]
fn a_line_with_no_line_break_at_the_end_and_a_bare_line_feed_are_lines() {
    let listing = run(Format::Machine, Limits::STANDARD, b"type=file; a\ntype=file; b").expect("a listing");

    assert_eq!(names(&listing), ["a", "b"]);
}

#[test]
fn a_line_that_is_too_long_is_skipped_to_its_end_and_the_next_one_is_read() {
    let mut text = Vec::new();

    text.extend_from_slice(b"type=file; before\n");
    text.extend_from_slice(b"type=file; ");
    text.extend_from_slice(&vec![b'x'; 10_000]);
    text.extend_from_slice(b"\ntype=file; after\n");

    let listing = run(Format::Machine, small(), &text).expect("a listing");

    assert_eq!(names(&listing), ["before", "after"]);
}

#[test]
fn a_line_that_is_exactly_as_long_as_the_limit_is_taken_and_one_byte_more_is_not() {
    let fits = format!("type=file; {}\n", "y".repeat(64 - "type=file; ".len()));
    let over = format!("type=file; {}\n", "z".repeat(64 - "type=file; ".len() + 1));
    // The line break does not count as part of the line.
    let listing = run(Format::Machine, small(), format!("{fits}{over}").as_bytes()).expect("a listing");

    assert_eq!(listing.entries.len(), 1);
    assert!(listing.entries[0].name.starts_with('y'));
}

#[test]
fn a_line_that_is_not_utf8_and_a_name_that_cannot_be_used_are_skipped() {
    let mut text = Vec::new();

    text.extend_from_slice(b"type=file; ok\n");
    text.extend_from_slice(b"type=file; bad\xff\xfe\n");
    text.extend_from_slice(b"type=file; a/b\n");
    text.extend_from_slice(b"type=file; nul\0name\n");
    text.extend_from_slice(b"type=file; lone\rcr\n");
    text.extend_from_slice(b"type=file; \n");
    text.extend_from_slice(b"type=file; ..\n");
    text.extend_from_slice(b"type=file; caf\xc3\xa9 \xe2\x82\xac\n");
    // A line with no `type` fact is no entry.
    text.extend_from_slice(b"garbage without facts\n");

    let listing = run(Format::Machine, Limits::STANDARD, &text).expect("a listing");

    assert_eq!(names(&listing), ["ok", "caf\u{e9} \u{20ac}"]);
}

#[test]
fn a_listing_of_more_than_the_limit_of_bytes_is_refused_and_skipped_lines_count() {
    let limits = Limits {
        listing: 100,
        ..Limits::STANDARD
    };
    let error = run(Format::Machine, limits, &[b'x'; 101]).expect_err("too large");

    assert_eq!(error.kind(), io::ErrorKind::Other);
    assert_eq!(error.to_string(), "the folder is too large to list");

    assert!(run(Format::Machine, limits, &[b'x'; 100]).is_ok());
}

#[test]
fn a_listing_of_too_many_entries_or_too_many_name_bytes_is_refused() {
    let entries = Limits {
        entries: 2,
        ..Limits::STANDARD
    };
    let error = run(Format::Machine, entries, b"type=file; a\ntype=file; b\ntype=file; c\n").expect_err("too many");

    assert_eq!(error.to_string(), "the folder has too many entries");
    assert!(run(Format::Machine, entries, b"type=file; a\ntype=file; b\n").is_ok());

    let bytes = Limits {
        name_bytes: 4,
        ..Limits::STANDARD
    };
    let error = run(Format::Machine, bytes, b"type=file; abc\ntype=file; de\n").expect_err("too many bytes");

    assert_eq!(error.to_string(), "the folder is too large to list");
}

#[test]
fn a_cancel_ends_the_read_before_the_next_chunk() {
    let cancel = AtomicBool::new(true);
    let error = read(
        &mut Cursor::new(b"type=file; a\n".to_vec()),
        &how(Format::Machine, Limits::STANDARD, &cancel),
    )
    .expect_err("cancelled");

    assert_eq!(error.kind(), io::ErrorKind::Interrupted);
}

/// A source that gives its chunks one at a time, and sets a flag after the first.
struct Stops<'a> {
    chunks: Vec<&'static [u8]>,
    cancel: &'a AtomicBool,
}

impl Read for Stops<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.chunks.is_empty() {
            return Ok(0);
        }

        let chunk = self.chunks.remove(0);

        buf[..chunk.len()].copy_from_slice(chunk);
        self.cancel.store(true, Ordering::Relaxed);

        Ok(chunk.len())
    }
}

#[test]
fn a_cancel_that_comes_during_the_read_stops_it() {
    let cancel = AtomicBool::new(false);
    let mut source = Stops {
        chunks: vec![b"type=file; a\n", b"type=file; b\n"],
        cancel: &cancel,
    };
    let error = read(&mut source, &how(Format::Machine, Limits::STANDARD, &cancel)).expect_err("cancelled");

    assert_eq!(error.kind(), io::ErrorKind::Interrupted);
    assert_eq!(source.chunks.len(), 1);
}

/// A source that ends with an error.
struct Fails(io::ErrorKind);

impl Read for Fails {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        Err(io::Error::new(self.0, "10.0.0.1:2121 /srv/secret"))
    }
}

#[test]
fn a_stalled_or_broken_data_connection_is_a_timeout_or_a_lost_connection_without_its_words() {
    let never = AtomicBool::new(false);

    for (kind, expected, text) in [
        (
            io::ErrorKind::TimedOut,
            io::ErrorKind::TimedOut,
            "the server did not answer in time",
        ),
        (
            io::ErrorKind::WouldBlock,
            io::ErrorKind::TimedOut,
            "the server did not answer in time",
        ),
        (
            io::ErrorKind::ConnectionReset,
            io::ErrorKind::ConnectionAborted,
            "the connection to the server was lost",
        ),
    ] {
        let error = read(&mut Fails(kind), &how(Format::Unix, Limits::STANDARD, &never)).expect_err("fails");

        assert_eq!(error.kind(), expected);
        assert_eq!(error.to_string(), text);
    }
}

/// A source that gives its bytes and then ends with an error (a TLS stream cut without its closing message).
struct Cut {
    bytes: Vec<u8>,
    kind: io::ErrorKind,
}

impl Read for Cut {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.bytes.is_empty() {
            return Err(self.kind.into());
        }

        let count = self.bytes.len().min(buf.len());

        buf[..count].copy_from_slice(&self.bytes[..count]);
        self.bytes.drain(..count);

        Ok(count)
    }
}

#[test]
fn a_secure_listing_that_ends_without_the_closing_message_fails_with_no_entry_and_no_name() {
    let never = AtomicBool::new(false);
    let mut reading = how(Format::Machine, Limits::STANDARD, &never);

    reading.secure = true;

    for bytes in [&b""[..], b"type=file; a\n", b"type=file; a\ntype=file; secret-na"] {
        let mut source = Cut {
            bytes: bytes.to_vec(),
            kind: io::ErrorKind::UnexpectedEof,
        };
        let error = read(&mut source, &reading).expect_err("a cut listing");

        assert_eq!(error.kind(), io::ErrorKind::Other);
        assert_eq!(
            error.to_string(),
            "the server's listing ended without its secure closing, so it may be incomplete"
        );
    }
}

#[test]
fn a_secure_listing_that_ends_with_the_closing_message_keeps_a_last_line_with_no_line_break() {
    let never = AtomicBool::new(false);
    let mut reading = how(Format::Machine, Limits::STANDARD, &never);

    reading.secure = true;

    let listing = read(&mut Cursor::new(b"type=file; a\ntype=file; b".to_vec()), &reading).expect("a listing");

    assert_eq!(names(&listing), ["a", "b"]);
}

#[test]
fn a_plain_listing_that_ends_without_the_closing_message_is_a_lost_connection_as_before() {
    let never = AtomicBool::new(false);
    let reading = how(Format::Unix, Limits::STANDARD, &never);
    let mut source = Cut {
        bytes: b"-rw-r--r-- 1 u g 12 Nov 5 2018 one\n".to_vec(),
        kind: io::ErrorKind::UnexpectedEof,
    };
    let error = read(&mut source, &reading).expect_err("fails");

    assert_ne!(
        error.to_string(),
        "the server's listing ended without its secure closing, so it may be incomplete"
    );
    assert_eq!(
        error.to_string(),
        from_io(&io::ErrorKind::UnexpectedEof.into()).to_string()
    );

    let listing = run(Format::Unix, Limits::STANDARD, b"-rw-r--r-- 1 u g 12 Nov 5 2018 one").expect("a listing");

    assert_eq!(names(&listing), ["one"]);
}

#[test]
fn a_target_that_is_too_long_is_not_kept_and_targets_are_only_kept_when_asked() {
    let long = format!("lrwxrwxrwx 1 u g 3 Nov 5 2018 ln -> /{}\n", "t".repeat(5000));
    let never = AtomicBool::new(false);
    let mut reading = how(
        Format::Unix,
        Limits {
            line: 16 * 1024,
            ..Limits::STANDARD
        },
        &never,
    );
    let kept = read(&mut Cursor::new(long.clone().into_bytes()), &reading).expect("a listing");

    assert_eq!(names(&kept), ["ln"]);
    assert!(kept.targets.is_empty());

    reading.targets = false;

    let short = "lrwxrwxrwx 1 u g 3 Nov 5 2018 ln -> /x\n";
    let without = read(&mut Cursor::new(short.as_bytes().to_vec()), &reading).expect("a listing");

    assert!(without.targets.is_empty());
}

#[test]
fn where_links_lead_counts_in_the_same_total_as_the_names() {
    let target = format!("/{}", "t".repeat(4000));
    let text: String = (0..64)
        .map(|number| format!("lrwxrwxrwx 1 u g 3 Nov 5 2018 l{number} -> {target}\n"))
        .collect();
    let limits = Limits {
        line: 16 * 1024,
        name_bytes: 64 * 1024,
        ..Limits::STANDARD
    };

    // The names are 64 * 3 bytes: the targets (256 KiB) are what is over the total.
    let error = run(Format::Unix, limits, text.as_bytes()).expect_err("too large");

    assert_eq!(error.kind(), io::ErrorKind::Other);
    assert_eq!(error.to_string(), "the folder is too large to list");

    // The same lines are fine when the targets are not kept.
    let never = AtomicBool::new(false);
    let mut reading = how(Format::Unix, limits, &never);

    reading.targets = false;

    let listing = read(&mut Cursor::new(text.into_bytes()), &reading).expect("a listing");

    assert_eq!(listing.entries.len(), 64);
}
