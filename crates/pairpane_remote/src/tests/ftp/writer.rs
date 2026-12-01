//! A file of an FTP server written through [`RemoteFs::create_new`] without the engine: what the writer says when it is
//! finished (size, mode, time), a name that is taken, and what a writer that is dropped, or a file that is discarded, leaves.

use std::fs;
use std::io::ErrorKind;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use pairpane_core::model::RemoteProtocol;
use pairpane_core::vfs::{RemoteFs, RemoteKind, WriteEnd};
use pretty_assertions::assert_eq;

use super::jobs::settled;
use super::{Ftp, names};
use crate::tests::down_rig::{tree, wait_until};
use crate::tests::path;
use crate::tests::transfer_fs::pattern;

/// A flag that is never set.
fn free() -> AtomicBool {
    AtomicBool::new(false)
}

fn end(mode: u32, modified_s: Option<u32>) -> WriteEnd {
    WriteEnd {
        mode,
        modified_s,
        sync: true,
    }
}

fn site(protocol: RemoteProtocol) -> (Ftp, Arc<dyn RemoteFs>) {
    let ftp = Ftp::offered();
    let fs = ftp.fs(protocol);

    (ftp, fs)
}

#[test]
fn a_file_is_written_whole_and_its_size_and_mode_are_told() {
    for protocol in [RemoteProtocol::Ftps, RemoteProtocol::Ftp] {
        let (ftp, fs) = site(protocol);
        let bytes = pattern(300_001);
        let mut writer = fs.create_new(&path("/new.bin"), 0o600).expect("created");

        for part in bytes.chunks(10_000) {
            writer.write(part, &free()).expect("written");
        }

        let finished = writer.finish(&end(0o640, None), &free());
        let meta = finished.meta.expect("whole");

        assert_eq!((meta.kind, meta.size), (RemoteKind::File, 300_001), "{protocol:?}");
        assert!(meta.modified_ms.is_some(), "{protocol:?}");
        assert!(!finished.synced, "nothing is flushed over FTP");
        assert!(fs::read(ftp.server.root().join("new.bin")).expect("file") == bytes);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            finished.meta_set.expect("the mode was set");
            assert_eq!(meta.mode, Some(0o640), "{protocol:?}");
            assert_eq!(
                fs::metadata(ftp.server.root().join("new.bin"))
                    .expect("metadata")
                    .permissions()
                    .mode()
                    & 0o777,
                0o640
            );
        }
    }
}

#[test]
fn a_file_of_nothing_is_written_over_ftps_and_plain_ftp() {
    for protocol in [RemoteProtocol::Ftps, RemoteProtocol::Ftp] {
        let (ftp, fs) = site(protocol);
        let mut writer = fs.create_new(&path("/empty.txt"), 0o600).expect("created");
        let finished = writer.finish(&end(0o644, None), &free());

        assert_eq!(finished.meta.expect("whole").size, 0, "{protocol:?}");
        assert_eq!(fs::read(ftp.server.root().join("empty.txt")).expect("file"), b"");
        assert_eq!(names(&*fs, "/"), ["empty.txt"]);
    }
}

#[test]
fn a_time_the_server_cannot_set_is_told_and_the_file_stays_whole() {
    let (ftp, fs) = site(RemoteProtocol::Ftps);
    let mut writer = fs.create_new(&path("/a.txt"), 0o600).expect("created");

    writer.write(b"alpha", &free()).expect("written");

    let finished = writer.finish(&end(0o644, Some(1_700_000_000)), &free());

    assert_eq!(finished.meta.expect("whole").size, 5);
    // `libunftp` has no `MFMT`: the part that was asked for and not applied is told of.
    assert_eq!(finished.meta_set.expect_err("not set").kind(), ErrorKind::Unsupported);
    assert_eq!(fs::read(ftp.server.root().join("a.txt")).expect("file"), b"alpha");
}

#[test]
fn a_name_that_is_taken_is_already_exists_and_the_file_is_not_touched() {
    for hidden in [&[][..], &["MLST"]] {
        let ftp = Ftp::offered();

        ftp.pool.hide_ftp_features(hidden);
        ftp.server.put("a.txt", b"mine");
        ftp.server.put("dir/b.txt", b"b");

        let fs = ftp.fs(RemoteProtocol::Ftps);

        for taken in ["/a.txt", "/dir"] {
            let error = fs.create_new(&path(taken), 0o600).map(|_| ()).expect_err("taken");

            assert_eq!(error.kind(), ErrorKind::AlreadyExists, "{taken} {hidden:?}");
            ftp.assert_clean(&error);
        }

        assert_eq!(fs::read(ftp.server.root().join("a.txt")).expect("file"), b"mine");
        assert_eq!(names(&*fs, "/"), ["a.txt", "dir"]);
    }
}

#[test]
fn a_writer_that_is_dropped_before_it_is_finished_removes_its_file() {
    let (ftp, fs) = site(RemoteProtocol::Ftps);
    let mut writer = fs.create_new(&path("/half.bin"), 0o600).expect("created");

    writer.write(&pattern(50_000), &free()).expect("written");

    // The server makes the file when the bytes come: a removal that came before it would find nothing to remove.
    wait_until("the file to be on the server", || !tree(ftp.server.root()).is_empty());
    drop(writer);

    settled(ftp.server.root(), &[]);

    // The site goes on.
    assert_eq!(names(&*fs, "/"), Vec::<String>::new());
}

#[test]
fn a_file_that_is_discarded_is_removed_in_the_background_and_the_call_does_not_wait() {
    let (ftp, fs) = site(RemoteProtocol::Ftps);

    ftp.server.put("a.txt", b"x");

    let started = Instant::now();

    fs.discard_file(&path("/a.txt")).expect("accepted");
    assert!(
        started.elapsed() < Duration::from_millis(250),
        "{:?}",
        started.elapsed()
    );
    settled(ftp.server.root(), &[]);

    // A file that is not there is not an error.
    fs.discard_file(&path("/none.txt")).expect("accepted");
}

#[test]
fn a_cancelled_write_is_interrupted_at_once_and_the_writer_fails_for_good() {
    let (ftp, fs) = site(RemoteProtocol::Ftps);
    let mut writer = fs.create_new(&path("/c.bin"), 0o600).expect("created");
    let cancel = AtomicBool::new(true);
    let started = Instant::now();
    let error = writer.write(b"abc", &cancel).expect_err("cancelled");

    assert_eq!(error.kind(), ErrorKind::Interrupted);
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "{:?}",
        started.elapsed()
    );
    ftp.assert_clean(&error);

    // The first failure is the answer of every later call, and no file stays.
    assert_eq!(
        writer.write(b"abc", &free()).expect_err("failed").kind(),
        ErrorKind::Interrupted
    );
    assert!(writer.finish(&end(0o644, None), &free()).meta.is_err());
    drop(writer);
    settled(ftp.server.root(), &[]);
}

#[test]
fn a_writer_does_not_write_after_its_end() {
    let (_ftp, fs) = site(RemoteProtocol::Ftp);
    let mut writer = fs.create_new(&path("/a.txt"), 0o600).expect("created");

    writer.write(b"abc", &free()).expect("written");
    writer.finish(&end(0o644, None), &free()).meta.expect("whole");

    assert!(writer.write(b"more", &free()).is_err());
    assert!(writer.finish(&end(0o644, None), &free()).meta.is_err());
}

#[test]
fn the_end_of_a_file_does_not_wait_for_the_drain_when_the_server_has_closed_its_side() {
    // The end reads what the server still sends for two seconds at the most; a server that ends its side of the data
    // (libunftp sends its closing message) is not waited for any longer than it takes to say so.
    for protocol in [RemoteProtocol::Ftps, RemoteProtocol::Ftp] {
        let (_ftp, fs) = site(protocol);

        for (name, size) in [("/empty.bin", 0), ("/small.bin", 1_000), ("/big.bin", 600_001)] {
            let mut writer = fs.create_new(&path(name), 0o600).expect("created");

            for part in pattern(size).chunks(10_000) {
                writer.write(part, &free()).expect("written");
            }

            let started = Instant::now();
            let finished = writer.finish(&end(0o644, None), &free());

            assert_eq!(finished.meta.expect("whole").size, size as u64, "{protocol:?} {name}");
            assert!(
                started.elapsed() < Duration::from_millis(1500),
                "{protocol:?} {name}: {:?}",
                started.elapsed()
            );
        }
    }
}
