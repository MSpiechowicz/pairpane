//! Downloads from an FTP server through the real engine (`pairpane_core::ops::Engine`) into a temporary folder, a file read
//! whole for a viewer, and the move that a server without `MLST` refuses.

use std::fs;
use std::io::ErrorKind;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use pairpane_core::model::{Answer, OpKind, Outcome, RemoteProtocol};
use pairpane_core::ops::{Fetched, MOVE_NEEDS_EXACT, fetch_server_file};
use pairpane_core::vfs::RemoteKind;
use pretty_assertions::assert_eq;

use super::jobs::{Jobs, binary, stalling_server, wait_in_the_file};
use super::{Client, Ftp, assert_clean};
use crate::Timeouts;
use crate::test_server::ftp::Script;
use crate::tests::down_rig::{long_ago, modified, set_times, tree};
use crate::tests::path;
use crate::tests::transfer_fs::pattern;

const TREE: [&str; 7] = [
    "big.bin",
    "tree/",
    "tree/a.txt",
    "tree/deep/",
    "tree/deep/binary.bin",
    "tree/deep/empty.txt",
    "tree/z.txt",
];

fn put_tree(ftp: &Ftp) {
    ftp.server.put("data/tree/a.txt", b"alpha");
    ftp.server.put("data/tree/z.txt", "ünï ✓".as_bytes());
    ftp.server.put("data/tree/deep/binary.bin", &binary());
    ftp.server.put("data/tree/deep/empty.txt", b"");
    ftp.server.put("data/big.bin", &pattern(1_500_001));

    for name in ["tree/a.txt", "tree/deep/binary.bin", "big.bin"] {
        set_times(&ftp.server.root().join("data").join(name));
    }
}

fn assert_whole(jobs: &Jobs) {
    assert_eq!(jobs.local_tree(), TREE);
    assert_eq!(fs::read(jobs.local("tree/a.txt")).expect("file"), b"alpha");
    assert_eq!(fs::read(jobs.local("tree/z.txt")).expect("file"), "ünï ✓".as_bytes());
    assert!(fs::read(jobs.local("tree/deep/binary.bin")).expect("file") == binary());
    assert_eq!(fs::read(jobs.local("tree/deep/empty.txt")).expect("file"), b"");
    assert!(fs::read(jobs.local("big.bin")).expect("file") == pattern(1_500_001));
}

#[test]
fn a_tree_is_copied_with_its_bytes_and_times_through_mlsd_and_through_list() {
    for hidden in [&[][..], &["MLST"]] {
        let ftp = Ftp::offered();
        let jobs = Jobs::new();

        ftp.pool.hide_ftp_features(hidden);
        put_tree(&ftp);

        let fs = ftp.fs(RemoteProtocol::Ftps);
        let before = tree(&ftp.server.root().join("data"));
        let ended = jobs.run(jobs.download(OpKind::Copy, &fs, "/data", &["tree", "big.bin"]));

        assert_eq!(ended.outcome, Outcome::Done, "{hidden:?}");
        assert_eq!(
            (ended.skipped, ended.errors.len()),
            (0, 0),
            "{hidden:?}: {:?}",
            ended.errors
        );
        assert_whole(&jobs);

        for name in ["tree/a.txt", "tree/deep/binary.bin", "big.bin"] {
            assert_eq!(modified(&jobs.local(name)), long_ago(), "{name} {hidden:?}");
        }

        assert_eq!(
            tree(&ftp.server.root().join("data")),
            before,
            "a copy leaves the server as it was"
        );
    }
}

#[test]
fn a_verified_download_passes() {
    let ftp = Ftp::offered();
    let jobs = Jobs::new();

    put_tree(&ftp);

    let fs = ftp.fs(RemoteProtocol::Ftps);
    let mut request = jobs.download(OpKind::Copy, &fs, "/data", &["tree", "big.bin"]);

    request.verify = true;

    let ended = jobs.run(request);

    assert_eq!(ended.outcome, Outcome::Done);
    assert_eq!(ended.errors.len(), 0, "{:?}", ended.errors);
    assert_whole(&jobs);
}

#[test]
fn a_file_that_is_there_is_asked_about_and_the_answer_is_followed() {
    let ftp = Ftp::offered();
    let jobs = Jobs::new();

    ftp.server.put("data/a.txt", b"from the server");
    fs::write(jobs.local("a.txt"), b"mine").expect("file");

    let fs = ftp.fs(RemoteProtocol::Ftps);

    for (answer, kept, skipped) in [
        (Answer::Skip, &b"mine"[..], 1),
        (Answer::Overwrite, &b"from the server"[..], 0),
    ] {
        let job = jobs.start(jobs.download(OpKind::Copy, &fs, "/data", &["a.txt"]));
        let question = jobs.conflict(job);

        assert_eq!(question.name, "a.txt");
        jobs.answer(&question, answer);

        let ended = jobs.ended(job);

        assert_eq!(
            (ended.outcome, ended.skipped, ended.errors.len()),
            (Outcome::Done, skipped, 0),
            "{answer:?}"
        );
        assert_eq!(fs::read(jobs.local("a.txt")).expect("file"), kept, "{answer:?}");
    }
}

#[test]
fn a_cancel_in_the_middle_of_a_file_ends_the_job_and_leaves_nothing() {
    let request = Duration::from_secs(2);
    let client = Client::with(Timeouts {
        request,
        ..crate::tests::quick()
    });
    let server = stalling_server();
    let fs = client.fs_on(RemoteProtocol::Ftp, server.port());
    let jobs = Jobs::new();
    let job = jobs.start(jobs.download(OpKind::Copy, &fs, "/", &["big.bin"]));

    wait_in_the_file(&server, &jobs);
    std::thread::sleep(Duration::from_millis(300));

    let started = Instant::now();

    jobs.cancel(job);

    let ended = jobs.ended(job);

    assert_eq!(ended.outcome, Outcome::Cancelled);
    assert!(started.elapsed() < request * 3, "{:?}", started.elapsed());
    assert_eq!(jobs.local_tree(), Vec::<String>::new(), "no partial file is left");

    // The connection that was in the middle of the file is gone; the site opens another.
    assert!(fs.read_dir(&path("/"), &Default::default()).is_ok());
    assert_eq!(server.connections(), 2);
}

/// A server with no `MLST` tells no exact size or time of a file: a move from it is refused before anything is written or
/// removed, anywhere, with the fixed words that tell the user that a copy is possible.
#[test]
fn a_move_from_a_server_without_mlst_is_refused_before_anything_changes() {
    let ftp = Ftp::offered();
    let jobs = Jobs::new();

    ftp.pool.hide_ftp_features(&["MLST"]);
    ftp.server.put("data/a.txt", b"alpha");
    ftp.server.put("data/dir/b.txt", b"b");

    let fs = ftp.fs(RemoteProtocol::Ftps);
    let before = tree(ftp.server.root());

    assert!(!fs.can_move());

    let ended = jobs.run(jobs.download(OpKind::Move, &fs, "/data", &["a.txt", "dir"]));

    assert_eq!(ended.failure(), MOVE_NEEDS_EXACT);
    assert_clean(
        &std::io::Error::other(ended.failure().to_owned()),
        ftp.server.port(),
        &[],
    );
    assert_eq!(tree(ftp.server.root()), before, "the server was changed");
    assert_eq!(jobs.local_tree(), Vec::<String>::new(), "something was put here");

    // A copy of the same items is not refused.
    let copied = jobs.run(jobs.download(OpKind::Copy, &fs, "/data", &["a.txt", "dir"]));

    assert_eq!((copied.outcome, copied.errors.len()), (Outcome::Done, 0));
    assert_eq!(jobs.local_tree(), ["a.txt", "dir/", "dir/b.txt"]);
    assert_eq!(tree(ftp.server.root()), before, "a copy leaves the server as it was");
}

#[test]
fn a_file_is_read_whole_for_a_viewer() {
    for hidden in [&[][..], &["MLST"]] {
        let ftp = Ftp::offered();

        ftp.pool.hide_ftp_features(hidden);
        ftp.server.put("docs/notes.txt", &binary());
        ftp.server.put("docs/big.bin", &pattern(300_000));
        set_times(&ftp.server.root().join("docs/notes.txt"));

        let fs = ftp.fs(RemoteProtocol::Ftps);
        let dir = path("/docs");

        let Fetched::Read { into, meta, .. } =
            fetch_server_file(&*fs, &dir, "notes.txt", 1 << 20, |_| Ok(Vec::new())).expect("fetched")
        else {
            panic!("too large");
        };

        assert!(into == binary(), "{hidden:?}");
        assert_eq!((meta.kind, meta.size), (RemoteKind::File, binary().len() as u64));
        assert_eq!(meta.modified_ms, Some(1_000_000_000_000), "{hidden:?}");

        match fetch_server_file(&*fs, &dir, "big.bin", 1000, |_| Ok(Vec::new())).expect("looked") {
            Fetched::TooLarge { size } => assert_eq!(size, 300_000),
            Fetched::Read { .. } => panic!("it is too large"),
        }

        let error = fetch_server_file(&*fs, &dir, "none.txt", 1000, |_| Ok(Vec::new())).expect_err("gone");

        assert_eq!(error.kind(), ErrorKind::NotFound, "{hidden:?}");
        ftp.assert_clean(&error);
    }
}

#[test]
fn a_read_into_nothing_does_not_end_the_file() {
    let client = Client::new();
    let server = Script::new().file(b"hello".to_vec()).start();
    let fs = client.fs_on(RemoteProtocol::Ftp, server.port());
    let mut reader = fs.open_read(&path("/f.bin")).expect("a file");
    let cancel = AtomicBool::new(false);
    let mut buffer = [0_u8; 16];

    assert_eq!(reader.read(&mut [], &cancel).expect("nothing"), 0);
    assert_eq!(reader.read(&mut buffer, &cancel).expect("the file"), 5);
    assert_eq!(&buffer[..5], b"hello");
    assert_eq!(reader.read(&mut buffer, &cancel).expect("the end"), 0);
}
