//! What an upload needs of a server: a new file made exclusively and written in order with several writes in flight, its
//! end (mode, time, flush, what the server says of it), a rename that does not replace, folders, and what a writer that is
//! dropped, cancelled or failed leaves behind (nothing).

use std::fs;
use std::io::ErrorKind;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use pairpane_core::vfs::{RemoteKind, RemoteWriter, WriteEnd};
use pretty_assertions::assert_eq;

use super::browse::connected;
use super::transfer_fs::{pattern, wait_for_open};
use super::up_rig::{TIME, assert_mode, end, eventually, meta_of, on_disk, open, write_all};
use super::{Harness, assert_fixed, path};
use crate::test_server::Settings;

#[test]
fn files_of_awkward_sizes_are_written_whole_and_in_order_whatever_the_pieces() {
    let (h, fs) = connected(Settings::default());

    h.server.put("up/keep", b"x");

    for (name, length, piece) in [
        ("empty", 0, 1),
        ("one", 1, 1),
        ("chunk", 32 * 1024, 100_000),
        ("chunk_and_one", 32 * 1024 + 1, 32 * 1024),
        ("two_chunks", 64 * 1024, 5),
        ("big", 700_001, 40_000),
        ("odd", 100_003, 1000),
    ] {
        let content = pattern(length);
        let mut writer = open(&*fs, &format!("/up/{name}"));

        if length > 0 {
            write_all(&mut *writer, &content, piece);
        }

        let finished = writer.finish(&end(), &AtomicBool::new(false));
        let meta = meta_of(finished);

        assert_eq!((meta.kind, meta.size), (RemoteKind::File, length as u64), "{name}");
        assert!(
            fs::read(on_disk(&h, &format!("up/{name}"))).expect("file") == content,
            "{name}"
        );
    }

    wait_for_open(&h, 0);
}

#[test]
fn the_file_is_private_while_it_is_written_and_has_its_mode_and_time_when_it_ends() {
    let (h, fs) = connected(Settings::default());

    h.server.put("up/keep", b"x");

    let mut writer = open(&*fs, "/up/file");

    write_all(&mut *writer, &pattern(50_000), 7000);

    assert_eq!(
        fs.lstat(&path("/up/file")).expect("lstat").map(|meta| meta.kind),
        Some(RemoteKind::File)
    );
    assert_mode(&h, "up/file", 0o600);

    // Bits that are not permissions are not sent: only the lowest nine count.
    let finished = writer.finish(
        &WriteEnd {
            mode: 0o104_755,
            ..end()
        },
        &AtomicBool::new(false),
    );

    assert!(finished.meta_set.is_ok());
    assert_eq!(meta_of(finished).size, 50_000);

    let seen = fs.lstat(&path("/up/file")).expect("lstat").expect("there");

    assert_eq!(seen.modified_ms, Some(i64::from(TIME) * 1000));
    assert_mode(&h, "up/file", 0o755);
}

#[test]
fn a_time_that_is_not_given_is_left_to_the_server() {
    let (h, fs) = connected(Settings::default());

    h.server.put("up/keep", b"x");

    let mut writer = open(&*fs, "/up/file");

    write_all(&mut *writer, b"abc", 3);

    let finished = writer.finish(
        &WriteEnd {
            modified_s: None,
            ..end()
        },
        &AtomicBool::new(false),
    );

    assert!(finished.meta_set.is_ok());

    let modified = meta_of(finished).modified_ms.expect("a time");

    assert!(
        modified > i64::from(TIME) * 1000,
        "the time of the server, not an old one"
    );
}

#[test]
fn a_flush_is_asked_for_where_the_server_offers_it_and_is_not_an_error_where_it_does_not() {
    for (settings, sync, flushed, requests) in [
        (Settings::default(), true, true, 1),
        (Settings::default(), false, false, 0),
        (
            Settings {
                no_fsync: true,
                ..Settings::default()
            },
            true,
            false,
            0,
        ),
    ] {
        let (h, fs) = connected(settings);

        h.server.put("up/keep", b"x");

        let mut writer = open(&*fs, "/up/file");

        write_all(&mut *writer, &pattern(40_000), 40_000);

        let finished = writer.finish(&WriteEnd { sync, ..end() }, &AtomicBool::new(false));

        assert_eq!(finished.synced, flushed, "sync {sync}");
        assert_eq!(meta_of(finished).size, 40_000);
        assert_eq!(h.server.counts.fsyncs.load(Ordering::Relaxed), requests);
    }
}

#[test]
fn a_file_cannot_be_made_where_something_is_not_even_a_link_that_points_nowhere() {
    let (h, fs) = connected(Settings::default());

    h.server.put("up/file", b"old");
    fs::create_dir(on_disk(&h, "up/folder")).expect("folder");

    #[cfg(unix)]
    std::os::unix::fs::symlink("nowhere", on_disk(&h, "up/dangling")).expect("link");

    for name in [
        "file",
        "folder",
        #[cfg(unix)]
        "dangling",
    ] {
        let error = fs
            .create_new(&path(&format!("/up/{name}")), 0o600)
            .err()
            .expect("refused");

        assert_eq!(error.kind(), ErrorKind::AlreadyExists, "{name}");
        assert_fixed(&error, h.server.addr);
    }

    assert_eq!(fs::read(on_disk(&h, "up/file")).expect("file"), b"old", "not touched");
    #[cfg(unix)]
    assert!(!on_disk(&h, "up/nowhere").exists(), "nothing was made through the link");
    assert_eq!(h.server.counts.open_handles.load(Ordering::Relaxed), 0);
}

#[test]
fn a_file_cannot_be_made_in_a_folder_that_is_not_there() {
    let (h, fs) = connected(Settings::default());

    let error = fs.create_new(&path("/none/file"), 0o600).err().expect("refused");

    assert_eq!(error.kind(), ErrorKind::NotFound);
    assert_fixed(&error, h.server.addr);
}

#[test]
fn a_server_that_refuses_attributes_still_has_a_whole_file_and_says_so() {
    let (h, fs) = connected(Settings {
        refuse_setstat: true,
        ..Settings::default()
    });

    h.server.put("up/keep", b"x");

    let mut writer = open(&*fs, "/up/file");

    write_all(&mut *writer, &pattern(1000), 1000);

    let finished = writer.finish(&end(), &AtomicBool::new(false));
    let meta_set = finished.meta_set.as_ref().expect_err("refused").kind();

    assert_eq!(meta_set, ErrorKind::PermissionDenied);
    assert_eq!(meta_of(finished).size, 1000, "the file is whole");

    let refused = fs
        .set_folder_meta(&path("/up"), 0o755, Some(TIME))
        .expect_err("refused");

    assert_eq!(refused.kind(), ErrorKind::PermissionDenied);
    assert_fixed(&refused, h.server.addr);
}

#[test]
fn writes_go_out_ahead_of_their_answers_but_never_more_than_sixteen() {
    let (h, fs) = connected(Settings::default());

    h.server.put("up/keep", b"x");

    let content = pattern(8 * 1024 * 1024 + 17);
    let mut writer = open(&*fs, "/up/big");

    write_all(&mut *writer, &content, 256 * 1024);

    let meta = meta_of(writer.finish(&end(), &AtomicBool::new(false)));
    let most = h.server.counts.max_writes_in_flight.load(Ordering::Relaxed);

    assert_eq!(meta.size, content.len() as u64);
    assert!(fs::read(on_disk(&h, "up/big")).expect("file") == content);
    assert!((1..=16).contains(&most), "{most} writes were on their way at once");
    assert_eq!(
        h.server.counts.writes.load(Ordering::Relaxed),
        content.len().div_ceil(32 * 1024)
    );
}

/// What a writer that was stopped gives back: itself, and the error that stopped it.
type Stopped = (Box<dyn RemoteWriter>, std::io::Error);

/// A server that never answers a WRITE, and a writer of a new file on it.
fn stalled() -> (Harness, Box<dyn RemoteWriter>) {
    let (h, fs) = connected(Settings {
        stall_writes: true,
        ..Settings::default()
    });

    h.server.put("up/keep", b"x");

    let writer = open(&*fs, "/up/stuck");

    (h, writer)
}

/// The same, with a writer that is sending a megabytes-sized buffer to it on another thread.
fn stuck_writing() -> (Harness, Arc<AtomicBool>, std::thread::JoinHandle<Stopped>) {
    let (h, mut writer) = stalled();
    let cancel = Arc::new(AtomicBool::new(false));
    let stop = Arc::clone(&cancel);
    let writing = std::thread::spawn(move || {
        let error = writer.write(&pattern(4 * 1024 * 1024), &stop).expect_err("cancelled");

        (writer, error)
    });

    (h, cancel, writing)
}

#[test]
fn a_write_that_waits_for_a_silent_server_is_held_to_sixteen_and_ends_when_cancelled() {
    let (h, cancel, writing) = stuck_writing();

    eventually("the writes did not go out ahead", || {
        h.server.counts.max_writes_in_flight.load(Ordering::Relaxed) == 16
    });
    std::thread::sleep(Duration::from_millis(300));

    assert_eq!(
        h.server.counts.max_writes_in_flight.load(Ordering::Relaxed),
        16,
        "no seventeenth while none is answered"
    );
    assert!(!writing.is_finished(), "the writer waits");

    let started = Instant::now();

    cancel.store(true, Ordering::Release);

    let (mut writer, error) = writing.join().expect("joined");

    assert_eq!(error.kind(), ErrorKind::Interrupted);
    assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
    assert_fixed(&error, h.server.addr);
    assert_eq!(
        writer.write(b"more", &cancel).expect_err("still cancelled").kind(),
        ErrorKind::Interrupted
    );
}

#[test]
fn an_end_that_waits_for_a_silent_server_is_cancelled_too() {
    let (h, mut writer) = stalled();
    let cancel = Arc::new(AtomicBool::new(false));

    write_all(&mut *writer, &pattern(100_000), 100_000);

    let stop = Arc::clone(&cancel);
    let ending = std::thread::spawn(move || {
        let finished = writer.finish(&end(), &stop);

        (writer, finished)
    });

    eventually("the write did not arrive", || {
        h.server.counts.writes.load(Ordering::Relaxed) > 0
    });

    let started = Instant::now();

    cancel.store(true, Ordering::Release);

    let (_writer, finished) = ending.join().expect("joined");

    assert_eq!(finished.meta.expect_err("not whole").kind(), ErrorKind::Interrupted);
    assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
}

#[test]
fn a_write_that_the_server_could_not_take_is_the_error_of_the_next_call_and_of_the_end() {
    let (h, fs) = connected(Settings {
        fail_writes_from: Some(100_000),
        ..Settings::default()
    });

    h.server.put("up/keep", b"x");

    let mut writer = open(&*fs, "/up/failing");
    let cancel = AtomicBool::new(false);
    let piece = pattern(32 * 1024);
    let started = Instant::now();
    let error = loop {
        match writer.write(&piece, &cancel) {
            Ok(()) => {
                assert!(
                    started.elapsed() < Duration::from_secs(5),
                    "the failure never came back"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(error) => break error,
        }
    };

    assert_eq!(error.kind(), ErrorKind::Other);
    assert_fixed(&error, h.server.addr);

    let again = writer.write(&piece, &cancel).expect_err("still failed");

    assert_eq!((again.kind(), again.to_string()), (error.kind(), error.to_string()));

    let finished = writer.finish(&end(), &cancel);

    assert_eq!(finished.meta.expect_err("not whole").kind(), ErrorKind::Other);
    assert!(finished.meta_set.is_err());
    assert!(on_disk(&h, "up/failing").exists(), "until the writer is dropped");

    drop(writer);
    eventually("the file stayed", || !on_disk(&h, "up/failing").exists());
    wait_for_open(&h, 0);
}

#[test]
fn a_writer_dropped_before_its_end_leaves_no_file_and_no_open_handle() {
    let (h, fs) = connected(Settings::default());

    h.server.put("up/keep", b"x");

    let mut writer = open(&*fs, "/up/dropped");

    write_all(&mut *writer, &pattern(500_000), 70_000);
    assert_eq!(h.server.counts.open_handles.load(Ordering::Relaxed), 1);

    drop(writer);
    eventually("the file stayed", || !on_disk(&h, "up/dropped").exists());
    wait_for_open(&h, 0);
    assert_eq!(
        fs::read(on_disk(&h, "up/keep")).expect("keep"),
        b"x",
        "nothing else was touched"
    );
}

#[test]
fn a_writer_whose_end_was_cancelled_is_dropped_without_leaving_the_file() {
    let (h, fs) = connected(Settings::default());

    h.server.put("up/keep", b"x");

    let mut writer = open(&*fs, "/up/cancelled");

    write_all(&mut *writer, &pattern(100_000), 100_000);

    let finished = writer.finish(&end(), &AtomicBool::new(true));

    assert_eq!(finished.meta.expect_err("cancelled").kind(), ErrorKind::Interrupted);

    drop(writer);
    eventually("the file stayed", || !on_disk(&h, "up/cancelled").exists());
    wait_for_open(&h, 0);
}

#[test]
fn a_writer_that_ended_well_leaves_its_file_when_dropped_and_refuses_more() {
    let (h, fs) = connected(Settings::default());

    h.server.put("up/keep", b"x");

    let mut writer = open(&*fs, "/up/done");
    let cancel = AtomicBool::new(false);

    writer.write(&[], &cancel).expect("an empty write is nothing");
    write_all(&mut *writer, b"whole", 5);
    meta_of(writer.finish(&end(), &cancel));

    assert!(writer.write(b"more", &cancel).is_err());
    assert!(writer.finish(&end(), &cancel).meta.is_err(), "ended once");

    drop(writer);
    wait_for_open(&h, 0);
    std::thread::sleep(Duration::from_millis(200));

    assert_eq!(fs::read(on_disk(&h, "up/done")).expect("file"), b"whole");
}
