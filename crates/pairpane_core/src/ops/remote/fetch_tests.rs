//! Reading a file of a server whole: what is read, what is refused before anything is opened, and that a file that changes
//! while it is read is never taken for the file that was asked for.

use std::io::{self, ErrorKind, Write};
#[cfg(unix)]
use std::os::unix::fs::symlink;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use pretty_assertions::assert_eq;

use crate::vfs::{RemoteFs, RemoteMeta, RemotePath};

use super::super::testing::pattern;
use super::testing::{Fake, Grow};
use super::{Fetched, fetch_server_file, server_revision};

const CHANGED: &str = "the file on the server changed while it was read";

/// Reads `name` of the root of the server into a `Vec`, taking at most `most` bytes. `made` counts the writers made.
fn fetch_counting(server: &Fake, name: &str, most: u64, made: &AtomicUsize) -> io::Result<Fetched<Vec<u8>>> {
    fetch_server_file(server, &RemotePath::root(), name, most, |size| {
        made.fetch_add(1, Ordering::SeqCst);

        Ok(Vec::with_capacity(usize::try_from(size).expect("small")))
    })
}

fn fetch(server: &Fake, name: &str, most: u64) -> io::Result<Fetched<Vec<u8>>> {
    fetch_counting(server, name, most, &AtomicUsize::new(0))
}

/// What the file `name` of the root of the server is, as a look at it says.
pub(super) fn meta_of(server: &Fake, name: &str) -> RemoteMeta {
    server
        .lstat(&RemotePath::root().join(name).expect("path"))
        .expect("a look")
        .expect("it is there")
}

fn read(fetched: Fetched<Vec<u8>>) -> (Vec<u8>, RemoteMeta, String) {
    match fetched {
        Fetched::Read { into, meta, revision } => (into, meta, revision),
        Fetched::TooLarge { size } => panic!("too large: {size}"),
    }
}

fn told(error: &io::Error) -> (ErrorKind, String) {
    (error.kind(), error.to_string())
}

#[test]
fn a_file_is_read_whole_with_what_the_server_said_of_it_and_a_revision_that_a_look_agrees_with() {
    let server = Fake::new();
    server.put("a.txt", b"hello server");
    server.switch(|switches| switches.short_reads = Some(5));

    let (bytes, meta, revision) = read(fetch(&server, "a.txt", 1024).expect("read"));

    assert_eq!(bytes, b"hello server");
    assert_eq!(meta.size, 12);
    assert_eq!(revision, server_revision(&meta_of(&server, "a.txt")));
    assert!(revision.starts_with("server-12-"), "{revision}");
    assert_eq!(server.handles(), 0, "the file is closed");
}

#[test]
fn a_file_of_exactly_the_most_is_read_and_one_byte_more_is_told_before_anything_is_opened() {
    let server = Fake::new();
    server.put("fits", b"12345");
    server.put("over", b"123456");
    let made = AtomicUsize::new(0);

    let fits = fetch_counting(&server, "fits", 5, &made).expect("read");
    let over = fetch_counting(&server, "over", 5, &made).expect("looked at");

    assert_eq!(read(fits).0, b"12345");
    assert!(matches!(over, Fetched::TooLarge { size: 6 }), "{over:?}");
    assert_eq!(
        made.load(Ordering::SeqCst),
        1,
        "only the file that fits was given a place"
    );
    assert_eq!(server.handles(), 0);
}

#[test]
fn an_empty_file_is_read_and_a_server_with_no_times_gives_a_revision_of_the_size_alone() {
    let server = Fake::new();
    server.put("empty", b"");
    server.switch(|switches| switches.no_mtime = true);

    let (bytes, _, revision) = read(fetch(&server, "empty", 1024).expect("read"));

    assert!(bytes.is_empty());
    assert_eq!(revision, "server-0-none");
}

#[test]
fn a_file_that_is_gone_a_folder_and_a_bad_name_are_refused_with_nothing_opened() {
    let server = Fake::new();
    server.put("folder/x", b"x");
    let made = AtomicUsize::new(0);

    let gone = fetch_counting(&server, "nothing", 1024, &made).expect_err("gone");
    let folder = fetch_counting(&server, "folder", 1024, &made).expect_err("a folder");

    assert_eq!(
        told(&gone),
        (
            ErrorKind::NotFound,
            "This file or its folder no longer exists on the server.".to_owned()
        )
    );
    assert_eq!(
        told(&folder),
        (
            ErrorKind::InvalidInput,
            "this is a folder on the server: only regular files are opened".to_owned()
        )
    );

    let before = server.round_trips();
    for name in ["", ".", "..", "a/b", "a\\b", "x.", "C:", "a:$DATA"] {
        let error = fetch_counting(&server, name, 1024, &made).expect_err("refused");

        assert_eq!(error.kind(), ErrorKind::InvalidInput, "{name:?}");
    }

    assert_eq!(
        server.round_trips(),
        before,
        "the server was not asked about a bad name"
    );
    assert_eq!(made.load(Ordering::SeqCst), 0);
    assert_eq!(server.handles(), 0);
}

#[test]
fn what_the_writer_cannot_take_and_what_the_server_cannot_send_fail_the_read() {
    let server = Fake::new();
    server.put("a.txt", b"abcdef");

    let full = fetch_server_file(
        &*server,
        &RemotePath::root(),
        "a.txt",
        1024,
        |_| -> io::Result<Vec<u8>> { Err(io::Error::other("no room")) },
    )
    .expect_err("no place");

    server.switch(|switches| switches.fail_after = Some(3));
    let cut = fetch(&server, "a.txt", 1024).expect_err("the connection was lost");

    assert_eq!(full.to_string(), "no room");
    assert_eq!(cut.kind(), ErrorKind::ConnectionAborted);
    assert_eq!(server.handles(), 0);
}

#[test]
fn a_file_that_grew_or_shrank_or_whose_size_the_server_got_wrong_is_never_taken() {
    // Grew before the first read: more bytes than the size the open file had.
    let grew = Fake::new();
    grew.put("a.txt", b"abc");
    let path = grew.at("a.txt");
    grew.switch(|switches| {
        switches.at_first_read = Some(Arc::new(move || {
            std::fs::write(&path, b"abcdef").expect("grown");
        }));
    });

    // Grew once the reader had served all it had: the look at the end says so.
    let late = Fake::new();
    late.put("a.txt", b"abc");
    late.switch(|switches| switches.grow = Grow::AtEnd);

    // A server whose size is one more, and one less, than what it sends.
    let more = Fake::new();
    more.put("a.txt", b"abc");
    more.switch(|switches| switches.size_skew = 1);
    let less = Fake::new();
    less.put("a.txt", b"abc");
    less.switch(|switches| switches.size_skew = -1);

    for (name, server) in [("grew", grew), ("late", late), ("more", more), ("less", less)] {
        let error = fetch(&server, "a.txt", 1024).expect_err(name);

        assert_eq!(told(&error), (ErrorKind::InvalidData, CHANGED.to_owned()), "{name}");
        assert_eq!(server.handles(), 0, "{name}");
    }
}

#[test]
fn a_file_that_grew_past_the_most_while_it_was_read_is_a_change_and_never_taken_for_too_large() {
    let server = Fake::new();
    server.put("a.txt", b"abcde");
    let path = server.at("a.txt");
    server.switch(|switches| {
        switches.at_first_read = Some(Arc::new(move || {
            std::fs::write(&path, vec![b'x'; 40]).expect("grown");
        }));
    });

    let error = fetch(&server, "a.txt", 10).expect_err("changed");

    assert_eq!(told(&error), (ErrorKind::InvalidData, CHANGED.to_owned()));
}

/// A writer that counts what it is given into `written`.
#[derive(Debug)]
struct Counting {
    written: Arc<AtomicUsize>,
}

impl Write for Counting {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.written.fetch_add(bytes.len(), Ordering::SeqCst);

        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_server_that_sends_more_than_the_size_it_said_is_read_one_byte_past_that_size_and_no_further() {
    let server = Fake::new();
    server.put("big", &pattern(600 * 1024));
    // The server says the file is 10 bytes, and sends 600 KiB: the room that was made for 10 bytes is all that is written to.
    server.switch(|switches| switches.size_skew = 10 - 600 * 1024);
    let written = Arc::new(AtomicUsize::new(0));
    let sink = Arc::clone(&written);

    let error = fetch_server_file(&*server, &RemotePath::root(), "big", 1024 * 1024, |size| {
        assert_eq!(size, 10);

        Ok(Counting { written: sink })
    })
    .expect_err("changed");

    assert_eq!(told(&error), (ErrorKind::InvalidData, CHANGED.to_owned()));
    assert!(
        written.load(Ordering::SeqCst) <= 11,
        "{}",
        written.load(Ordering::SeqCst)
    );
    assert_eq!(server.handles(), 0);
}

#[cfg(unix)]
#[test]
fn a_link_to_a_file_a_folder_or_nothing_is_refused_and_never_followed() {
    let server = Fake::new();
    server.put("target.txt", b"target");
    server.put("folder/x", b"x");
    symlink("target.txt", server.at("to-file")).expect("link");
    symlink("folder", server.at("to-folder")).expect("link");
    symlink("nowhere", server.at("dangling")).expect("link");
    let made = AtomicUsize::new(0);

    for name in ["to-file", "to-folder", "dangling"] {
        let error = fetch_counting(&server, name, 1024, &made).expect_err("a link");

        assert_eq!(
            told(&error),
            (
                ErrorKind::InvalidInput,
                "this is a link on the server: only regular files are opened".to_owned()
            ),
            "{name}"
        );
    }

    assert_eq!(made.load(Ordering::SeqCst), 0);
    assert_eq!(server.handles(), 0);
}

/// Makes the name `a.txt` a link to `target` of the server right after the server looked at it.
#[cfg(unix)]
fn swap_for_link_to(server: &Fake, target: &str) {
    let root = server.at("");
    let target = root.join(target);
    let swap = Arc::new(move || {
        std::fs::remove_file(root.join("a.txt")).expect("removed");
        symlink(&target, root.join("a.txt")).expect("link");
    });

    server.switch(|switches| switches.after_lstat = Some(("/a.txt".to_owned(), swap)));
}

#[cfg(unix)]
#[test]
fn a_name_swapped_for_a_folder_after_the_look_is_refused_by_what_is_open() {
    let server = Fake::new();
    server.put("a.txt", b"abc");
    server.put("other/x", b"x");
    swap_for_link_to(&server, "other");
    let made = AtomicUsize::new(0);

    let error = fetch_counting(&server, "a.txt", 1024, &made).expect_err("not a file");

    assert_eq!(
        told(&error),
        (
            ErrorKind::InvalidInput,
            "this is a folder on the server: only regular files are opened".to_owned()
        )
    );
    assert_eq!(made.load(Ordering::SeqCst), 0);
}

#[cfg(unix)]
#[test]
fn a_name_swapped_for_a_link_to_another_file_after_the_look_is_not_read() {
    let server = Fake::new();
    server.put("a.txt", b"abc");
    server.put("other.txt", b"a file of another size");
    swap_for_link_to(&server, "other.txt");
    let made = AtomicUsize::new(0);

    let error = fetch_counting(&server, "a.txt", 1024, &made).expect_err("not the file that was looked at");

    assert_eq!(told(&error), (ErrorKind::InvalidData, CHANGED.to_owned()));
    assert_eq!(made.load(Ordering::SeqCst), 0, "nothing was given a place");
    assert_eq!(server.handles(), 0);
}

/// A server whose folder `/A` is a link to the folder `/B` (which holds a file of the same name that is not `/A`'s), and goes
/// back to being the folder it was, holding its own file, once the first read of a file has been made.
#[cfg(unix)]
fn folder_swapped_for_a_link_until_the_first_read(server: &Fake) {
    server.put("B/f.txt", b"what is in the other folder");
    symlink("B", server.at("A")).expect("link");
    let root = server.at("");
    let back = Arc::new(move || {
        std::fs::remove_file(root.join("A")).expect("link removed");
        std::fs::create_dir(root.join("A")).expect("folder");
        std::fs::write(root.join("A/f.txt"), b"its own").expect("file");
    });

    server.switch(|switches| switches.at_first_read = Some(back));
}

#[cfg(unix)]
#[test]
fn a_file_read_through_a_folder_that_was_a_link_to_another_folder_and_is_not_any_more_is_never_taken() {
    let server = Fake::new();
    folder_swapped_for_a_link_until_the_first_read(&server);

    let error = fetch_server_file(&*server, &RemotePath::new("/A").expect("path"), "f.txt", 1024, |size| {
        Ok(Vec::with_capacity(usize::try_from(size).expect("small")))
    })
    .expect_err("the name is not the file that was read");

    assert_eq!(told(&error), (ErrorKind::InvalidData, CHANGED.to_owned()));
    assert_eq!(server.handles(), 0);
}

#[test]
fn a_name_that_is_gone_or_another_file_when_the_read_is_done_is_a_change() {
    let gone = Fake::new();
    gone.put("a.txt", b"abc");
    let path = gone.at("a.txt");
    gone.switch(|switches| switches.at_first_read = Some(Arc::new(move || std::fs::remove_file(&path).expect("gone"))));

    // Another file of the same size at the name: the time tells.
    let other = Fake::new();
    other.put("a.txt", b"abc");
    let path = other.at("a.txt");
    other.switch(|switches| {
        switches.at_first_read = Some(Arc::new(move || {
            std::fs::remove_file(&path).expect("gone");
            std::fs::write(&path, b"xyz").expect("another");
            let later = std::time::SystemTime::now() + std::time::Duration::from_secs(3600);
            std::fs::File::options()
                .write(true)
                .open(&path)
                .expect("open")
                .set_modified(later)
                .expect("time");
        }));
    });

    for (what, server) in [("gone", gone), ("other", other)] {
        let error = fetch(&server, "a.txt", 1024).expect_err(what);

        assert_eq!(told(&error), (ErrorKind::InvalidData, CHANGED.to_owned()), "{what}");
    }
}
