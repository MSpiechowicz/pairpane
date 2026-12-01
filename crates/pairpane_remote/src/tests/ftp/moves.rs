//! Moves to and from an FTP server (`libunftp`) through the real engine: with `MLST` a move is done and the originals go
//! only once the copy is whole; without it a move is refused before anything is written or removed, and a copy is not.

use std::fs;

use pairpane_core::model::{Answer, OpKind, Outcome, RemoteProtocol};
use pairpane_core::ops::{MOVE_NEEDS_EXACT, MOVE_NEEDS_SECURE};
use pretty_assertions::assert_eq;

use super::jobs::{Jobs, assert_only_not_kept, binary, settled};
use super::upload::{make_data, put_tree};
use super::{Ftp, assert_clean};
use crate::tests::down_rig::{long_ago, modified, set_times, tree};
use crate::tests::transfer_fs::pattern;

#[test]
fn a_move_to_the_server_removes_the_originals_once_the_copy_is_whole() {
    for verify in [false, true] {
        let ftp = Ftp::offered();
        let jobs = Jobs::new();
        let paths = put_tree(&jobs);
        let before = jobs.local_tree();

        make_data(&ftp);

        let fs = ftp.fs(RemoteProtocol::Ftps);

        assert!(fs.can_move());

        let mut request = jobs.upload(OpKind::Move, &fs, "/data", &["tree", "big.bin", "odd"]);

        request.verify = verify;

        let ended = jobs.run(request);
        let told: Vec<&str> = paths.iter().map(String::as_str).collect();

        // The server cannot set the time (no `MFMT`): that is told of, and the originals go all the same.
        assert_only_not_kept(&ended, &told);
        assert_eq!(
            jobs.local_tree(),
            Vec::<String>::new(),
            "verify {verify}: the originals are gone"
        );

        let expected: Vec<&str> = before.iter().map(String::as_str).collect();

        settled(&ftp.server.root().join("data"), &expected);
        assert!(
            fs::read(ftp.server.root().join("data/big.bin")).expect("file") == pattern(1_500_001),
            "verify {verify}"
        );
        assert!(
            fs::read(ftp.server.root().join("data/tree/deep/binary.bin")).expect("file") == binary(),
            "verify {verify}"
        );
        assert_eq!(
            fs::read(ftp.server.root().join("data/tree/deep/empty.txt")).expect("file"),
            b""
        );
    }
}

#[test]
fn a_move_that_is_skipped_keeps_the_original_and_the_name_on_the_server() {
    let ftp = Ftp::offered();
    let jobs = Jobs::new();

    ftp.server.put("data/a.txt", b"old");
    jobs.put_local("a.txt", b"new");
    jobs.put_local("b.txt", b"b");

    let fs = ftp.fs(RemoteProtocol::Ftps);
    let job = jobs.start(jobs.upload(OpKind::Move, &fs, "/data", &["a.txt", "b.txt"]));
    let question = jobs.conflict(job);

    assert_eq!(question.name, "a.txt");
    jobs.answer(&question, Answer::Skip);

    let ended = jobs.ended(job);

    assert_eq!((ended.outcome, ended.skipped), (Outcome::Done, 1));
    assert_eq!(jobs.local_tree(), ["a.txt"], "only the file that was not copied stays");
    assert_eq!(fs::read(jobs.local("a.txt")).expect("file"), b"new");
    settled(&ftp.server.root().join("data"), &["a.txt", "b.txt"]);
    assert_eq!(fs::read(ftp.server.root().join("data/a.txt")).expect("file"), b"old");
}

#[test]
fn a_move_from_the_server_removes_the_originals_after_their_size_and_time_are_checked() {
    let ftp = Ftp::offered();
    let jobs = Jobs::new();

    ftp.server.put("data/tree/a.txt", b"alpha");
    ftp.server.put("data/tree/deep/binary.bin", &binary());
    ftp.server.put("data/tree/deep/empty.txt", b"");
    ftp.server.put("data/tree/deep/more/z.txt", b"z");
    ftp.server.put("data/big.bin", &pattern(1_500_001));
    ftp.server.put("data/keep.txt", b"keep");

    for name in ["tree/a.txt", "tree/deep/binary.bin", "big.bin"] {
        set_times(&ftp.server.root().join("data").join(name));
    }

    let fs = ftp.fs(RemoteProtocol::Ftps);
    let ended = jobs.run(jobs.download(OpKind::Move, &fs, "/data", &["tree", "big.bin"]));

    assert_eq!(
        (ended.outcome, ended.skipped, ended.errors.len()),
        (Outcome::Done, 0, 0),
        "{:?}",
        ended.errors
    );
    assert_eq!(
        jobs.local_tree(),
        [
            "big.bin",
            "tree/",
            "tree/a.txt",
            "tree/deep/",
            "tree/deep/binary.bin",
            "tree/deep/empty.txt",
            "tree/deep/more/",
            "tree/deep/more/z.txt"
        ]
    );
    assert!(fs::read(jobs.local("big.bin")).expect("file") == pattern(1_500_001));
    assert_eq!(modified(&jobs.local("tree/a.txt")), long_ago());
    assert_eq!(
        tree(ftp.server.root()),
        ["data/", "data/keep.txt"],
        "what was moved is gone, the rest is not"
    );
}

/// A server that cannot be moved to or from (`protocol` and the `hidden` features make it so): a move either way is refused with
/// `text` before anything changes, and a copy of the same items is done.
fn assert_copy_only(protocol: RemoteProtocol, hidden: &[&str], text: &str) {
    let ftp = Ftp::offered();
    let jobs = Jobs::new();

    ftp.pool.hide_ftp_features(hidden);
    ftp.server.put("data/a.txt", b"alpha");
    ftp.server.put("data/dir/b.txt", b"b");
    jobs.put_local("up/c.txt", b"going up");

    let fs = ftp.fs(protocol);
    let on_server = tree(ftp.server.root());
    let here = jobs.local_tree();

    assert!(!fs.can_move(), "{protocol:?} {hidden:?}");
    assert_eq!(fs.move_refusal(), text, "{protocol:?} {hidden:?}");

    for (what, request) in [
        ("up", jobs.upload(OpKind::Move, &fs, "/data", &["up"])),
        ("down", jobs.download(OpKind::Move, &fs, "/data", &["a.txt", "dir"])),
    ] {
        let ended = jobs.run(request);

        assert_eq!(ended.failure(), text, "{protocol:?} {hidden:?} {what}");
        assert_clean(
            &std::io::Error::other(ended.failure().to_owned()),
            ftp.server.port(),
            &[],
        );
        assert_eq!(tree(ftp.server.root()), on_server, "{what}: the server was changed");
        assert_eq!(jobs.local_tree(), here, "{what}: this computer was changed");
    }

    assert_eq!(fs::read(jobs.local("up/c.txt")).expect("file"), b"going up");

    // The copy of the same items is done, with the originals where they were.
    let copied = jobs.run(jobs.upload(OpKind::Copy, &fs, "/data", &["up"]));

    assert_eq!(copied.outcome, Outcome::Done);
    assert_eq!(
        fs::read(ftp.server.root().join("data/up/c.txt")).expect("file"),
        b"going up"
    );
    assert_eq!(jobs.local_tree(), here, "a copy leaves this computer as it was");
    settled(&ftp.server.root().join("data/up"), &["c.txt"]);
}

#[test]
fn without_mlst_a_move_either_way_is_refused_before_anything_changes_and_a_copy_is_not() {
    assert_copy_only(RemoteProtocol::Ftps, &["MLST"], MOVE_NEEDS_EXACT);
}

#[test]
fn over_plain_ftp_a_move_either_way_is_refused_even_with_mlst_and_a_copy_is_not() {
    // The facts a move compares are only as good as the connection that carries them: with `MLST`, but in the clear, the
    // server is copy-only, in words of its own; without `MLST` too, it says that.
    assert_copy_only(RemoteProtocol::Ftp, &[], MOVE_NEEDS_SECURE);
    assert_copy_only(RemoteProtocol::Ftp, &["MLST"], MOVE_NEEDS_EXACT);
}

#[test]
fn the_same_server_takes_a_move_over_ftps() {
    let ftp = Ftp::offered();

    assert!(ftp.fs(RemoteProtocol::Ftps).can_move());
    // A second site on the same server over plain FTP is another site, and says no.
    assert!(!ftp.fs(RemoteProtocol::Ftp).can_move());
}
