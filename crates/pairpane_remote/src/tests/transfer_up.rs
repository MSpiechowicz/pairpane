//! Uploads through the real engine: `pairpane_core::ops::Engine` copying and moving from a temporary folder to the
//! in-process server over real SFTP. The tests of what goes wrong are in `transfer_up_stop`.

use std::fs;
use std::sync::atomic::Ordering;

use pairpane_core::model::{Answer, ConflictInfo, OpKind, Outcome};
use pretty_assertions::assert_eq;

use super::down_rig::{Ended, Rig, long_ago, modified, set_times, tree};
use super::transfer_fs::pattern;
use super::up_rig::{assert_mode, assert_server_tree, set_mode};
use crate::test_server::Settings;

/// The tree every upload test starts from, in the rig's local folder: modes and times that are no one's default.
pub(super) fn put_tree(rig: &Rig) {
    for (name, content, mode) in [
        ("tree/a.txt", b"alpha".to_vec(), 0o640),
        ("tree/deep/b.bin", pattern(700_001), 0o755),
        ("tree/deep/empty.txt", Vec::new(), 0o600),
        ("c.txt", b"c".to_vec(), 0o604),
    ] {
        let file = rig.put_local(name, &content);

        set_mode(&file, mode);
        set_times(&file);
    }

    // The folders last: what is put in them changes their time.
    set_mode(&rig.local.path().join("tree"), 0o750);
    set_mode(&rig.local.path().join("tree/deep"), 0o710);
    #[cfg(unix)]
    for folder in ["tree", "tree/deep"] {
        set_times(&rig.local.path().join(folder));
    }

    fs::create_dir_all(rig.on_server("data")).expect("the target folder");
}

pub(super) const TREE: [&str; 6] = [
    "c.txt",
    "tree/",
    "tree/a.txt",
    "tree/deep/",
    "tree/deep/b.bin",
    "tree/deep/empty.txt",
];

/// The server holds the tree whole, with the modes and times of the local one.
pub(super) fn assert_whole(rig: &Rig) {
    assert_server_tree(&rig.h, "data", &TREE);

    let server = rig.on_server("data");

    assert_eq!(fs::read(server.join("tree/a.txt")).expect("file"), b"alpha");
    assert!(fs::read(server.join("tree/deep/b.bin")).expect("file") == pattern(700_001));
    assert_eq!(fs::read(server.join("tree/deep/empty.txt")).expect("file"), b"");
    assert_eq!(fs::read(server.join("c.txt")).expect("file"), b"c");

    for (name, mode) in [
        ("tree/a.txt", 0o640),
        ("tree/deep/b.bin", 0o755),
        ("tree/deep/empty.txt", 0o600),
        ("c.txt", 0o604),
        ("tree", 0o750),
        ("tree/deep", 0o710),
    ] {
        assert_mode(&rig.h, &format!("data/{name}"), mode);
    }

    for name in ["tree/a.txt", "tree/deep/b.bin", "tree/deep/empty.txt", "c.txt"] {
        assert_eq!(modified(&server.join(name)), long_ago(), "{name}");
    }

    #[cfg(unix)]
    for name in ["tree", "tree/deep"] {
        assert_eq!(modified(&server.join(name)), long_ago(), "{name}: after its contents");
    }
}

pub(super) fn assert_clean(ended: &Ended) {
    assert_eq!(ended.outcome, Outcome::Done);
    assert_eq!((ended.skipped, ended.errors.len()), (0, 0), "{:?}", ended.errors);
}

#[test]
fn a_tree_is_copied_with_its_bytes_modes_and_times_and_the_originals_stay() {
    let mut rig = Rig::new(Settings::default());

    put_tree(&rig);

    let ended = rig.upload(OpKind::Copy, "/data", &["tree", "c.txt"]);

    assert_clean(&ended);
    assert_whole(&rig);
    assert_eq!(rig.local_tree(), TREE, "a copy leaves this computer as it was");
    assert_eq!(
        rig.h.server.counts.fsyncs.load(Ordering::Relaxed),
        0,
        "no flush for a copy"
    );
    rig.no_handles_left();
}

/// Moves the tree of [`put_tree`] from the rig's folder to the server's, and checks that it is whole there and gone here.
fn move_tree(rig: &mut Rig) {
    put_tree(rig);

    let ended = rig.upload(OpKind::Move, "/data", &["tree", "c.txt"]);

    assert_clean(&ended);
    assert_whole(rig);
    assert_eq!(
        rig.local_tree(),
        Vec::<String>::new(),
        "files and folders are gone from this computer"
    );
}

#[test]
fn a_move_removes_the_originals_after_every_file_is_in_place_and_flushed() {
    let mut rig = Rig::new(Settings::default());

    move_tree(&mut rig);

    let counts = &rig.h.server.counts;

    assert_eq!(counts.fsyncs.load(Ordering::Relaxed), 4, "one flush for each file");
    assert_eq!(
        counts.renames.load(Ordering::Relaxed),
        4,
        "one rename into place for each file"
    );
    rig.no_handles_left();
}

#[test]
fn a_move_goes_on_where_the_server_cannot_flush() {
    let mut rig = Rig::new(Settings {
        no_fsync: true,
        ..Settings::default()
    });

    move_tree(&mut rig);

    assert_eq!(rig.h.server.counts.fsyncs.load(Ordering::Relaxed), 0);
}

#[test]
fn a_verified_upload_passes() {
    let mut rig = Rig::new(Settings::default());

    put_tree(&rig);

    for kind in [OpKind::Copy, OpKind::Move] {
        let mut request = rig.upload_request(kind, "/data", &["tree", "c.txt"]);

        request.verify = true;

        let ended = rig.run(request);

        assert_clean(&ended);
        assert_whole(&rig);

        if kind == OpKind::Copy {
            fs::remove_dir_all(rig.on_server("data/tree")).expect("removed");
            fs::remove_file(rig.on_server("data/c.txt")).expect("removed");
        }
    }

    assert_eq!(rig.local_tree(), Vec::<String>::new());
}

#[test]
fn a_name_the_server_has_is_asked_about_and_overwrite_replaces_it_by_moving_it_aside() {
    let mut rig = Rig::new(Settings::default());

    rig.h.server.put("data/a.txt", b"old");
    set_mode(&rig.on_server("data/a.txt"), 0o600);
    set_mode(&rig.put_local("a.txt", b"new content"), 0o640);

    let job = rig.start(rig.upload_request(OpKind::Copy, "/data", &["a.txt"]));
    let question = rig.answer_conflict(job, Answer::Overwrite);
    let ended = rig.ended(job);

    assert_eq!(question.name, "a.txt");
    assert_eq!((question.source.size, question.target.size), (11, 3));
    assert!(
        !question.comparable,
        "the file on the server is not read to be compared"
    );
    assert_clean(&ended);
    assert_eq!(fs::read(rig.on_server("data/a.txt")).expect("file"), b"new content");
    assert_mode(&rig.h, "data/a.txt", 0o640);
    assert_server_tree(&rig.h, "data", &["a.txt"]);
    assert_eq!(
        rig.h.server.counts.renames.load(Ordering::Relaxed),
        2,
        "the old file aside, the new one into place"
    );
    rig.no_handles_left();
}

/// A move of `a.txt`, which both sides have, answered with `answer`: the question and how the job ended.
fn moved_over_a_name(rig: &mut Rig, answer: Answer) -> (ConflictInfo, Ended) {
    rig.h.server.put("data/a.txt", b"old");
    rig.put_local("a.txt", b"new");

    let job = rig.start(rig.upload_request(OpKind::Move, "/data", &["a.txt"]));
    let question = rig.answer_conflict(job, answer);

    (question, rig.ended(job))
}

#[test]
fn rename_keeps_the_file_on_the_server_and_puts_the_new_one_beside_it() {
    let mut rig = Rig::new(Settings::default());
    let (question, ended) = moved_over_a_name(&mut rig, Answer::Rename);

    assert_eq!(question.suggested, "a (2).txt");
    assert_clean(&ended);
    assert_eq!(fs::read(rig.on_server("data/a.txt")).expect("file"), b"old");
    assert_eq!(fs::read(rig.on_server("data/a (2).txt")).expect("file"), b"new");
    assert_server_tree(&rig.h, "data", &["a (2).txt", "a.txt"]);
    assert_eq!(rig.local_tree(), Vec::<String>::new(), "the move took the original");
}

#[test]
fn skip_leaves_both_files_and_a_move_keeps_the_original() {
    let mut rig = Rig::new(Settings::default());
    let (_, ended) = moved_over_a_name(&mut rig, Answer::Skip);

    assert_eq!(
        (ended.outcome, ended.skipped, ended.errors.len()),
        (Outcome::Done, 1, 0)
    );
    assert_eq!(fs::read(rig.on_server("data/a.txt")).expect("file"), b"old");
    assert_eq!(rig.local_tree(), ["a.txt"]);
    assert_server_tree(&rig.h, "data", &["a.txt"]);
}

#[test]
fn a_server_that_refuses_modes_and_times_still_has_the_files_and_a_move_still_takes_the_originals() {
    let mut rig = Rig::new(Settings {
        refuse_setstat: true,
        ..Settings::default()
    });

    rig.h.server.put("data/keep", b"x");
    rig.put_local("a.txt", b"alpha");
    rig.put_local("d/x.txt", b"x");

    let ended = rig.upload(OpKind::Move, "/data", &["a.txt", "d"]);
    let mut failed: Vec<_> = ended.errors.iter().map(|item| item.path.as_str()).collect();

    failed.sort_unstable();

    assert_eq!(ended.outcome, Outcome::Done);
    assert_eq!(failed, ["a.txt", "d", "d/x.txt"], "each is told of");
    assert!(
        ended
            .errors
            .iter()
            .all(|item| item.error.message.contains("did not take its permissions or time")),
        "{:?}",
        ended.errors
    );
    assert_eq!(fs::read(rig.on_server("data/a.txt")).expect("file"), b"alpha");
    assert_eq!(fs::read(rig.on_server("data/d/x.txt")).expect("file"), b"x");
    assert_mode(&rig.h, "data/a.txt", 0o600);
    assert_eq!(
        rig.local_tree(),
        Vec::<String>::new(),
        "the originals went all the same"
    );
    assert_server_tree(&rig.h, "data", &["a.txt", "d/", "d/x.txt", "keep"]);
    rig.no_handles_left();
}

#[test]
fn a_server_folder_that_is_the_folder_of_the_items_is_refused_before_anything_is_written() {
    for kind in [OpKind::Copy, OpKind::Move] {
        let mut rig = Rig::new(Settings::default());

        rig.h.server.put("data/a.txt", b"mine");

        // The server's root is on this computer: its folder is the one the items are in.
        let served = rig.on_server("data");
        let before = tree(rig.h.server.root.path());
        let mut request = rig.upload_request(kind, "/data", &["a.txt"]);

        request.from = served.clone();

        let ended = rig.run(request);

        assert_eq!(
            ended.failure(),
            "the folder of the items is the target folder",
            "{kind:?}"
        );
        assert_eq!(fs::read(served.join("a.txt")).expect("file"), b"mine");
        assert_server_tree(&rig.h, "", &before.iter().map(String::as_str).collect::<Vec<_>>());
    }
}
