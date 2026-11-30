//! What the uploads depend on, against the real OpenSSH `sftp-server` instead of the test server's own service: that its
//! rename does not replace, that an exclusive create is refused by a link that points nowhere, that a file is flushed, that
//! `lsetstat@openssh.com` does not follow a link, and that the whole of an upload (the replacement of a file by moving
//! the old one aside, a tree copied and moved) comes out right. The test server pipes its SFTP channel to the program
//! (`Settings::sftp_server`); the tests skip, with a note, on a machine that has none, unless `PAIRPANE_REQUIRE_SFTP_SERVER`
//! is set (CI, on the systems that have it).
//!
//! The real `sftp-server` is not confined to the test server's root: it takes the machine's paths. These tests therefore
//! name every remote path from the root's real path (links resolved), and look only below it. That is test-only: the
//! app's servers are what their owners made them.

use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use pairpane_core::model::{Answer, OpKind};
use pairpane_core::vfs::WriteEnd;
use pretty_assertions::assert_eq;

use super::down_rig::{Rig, long_ago, modified, set_times};
use super::path;
use super::transfer_fs::pattern;
use super::transfer_up::{TREE, assert_clean, assert_whole, put_tree};
use super::up_rig::{TIME, assert_mode, assert_server_tree, end, meta_of, open, set_mode, time, write_all};
use crate::test_server::Settings;

/// Where the program is on the systems that have it: OpenSSH's own layout, the BSDs', macOS's and Arch's.
const PROGRAMS: [&str; 4] = [
    "/usr/lib/openssh/sftp-server",
    "/usr/libexec/openssh/sftp-server",
    "/usr/libexec/sftp-server",
    "/usr/lib/ssh/sftp-server",
];

/// The real `sftp-server` of this machine; `None`, with a note, when there is none. Where `PAIRPANE_REQUIRE_SFTP_SERVER`
/// is set (CI) a missing program fails the test instead.
pub(super) fn sftp_server() -> Option<PathBuf> {
    let found = PROGRAMS.iter().map(PathBuf::from).find(|program| program.is_file());

    if found.is_none() {
        assert!(
            std::env::var_os("PAIRPANE_REQUIRE_SFTP_SERVER").is_none_or(|value| value.is_empty()),
            "PAIRPANE_REQUIRE_SFTP_SERVER is set and there is no sftp-server"
        );
        eprintln!("skipped: there is no OpenSSH sftp-server on this machine");
    }

    found
}

/// A rig whose server is the real `sftp-server`, and where the files are; `None` when there is none.
pub(super) fn real() -> Option<Rig> {
    let program = sftp_server()?;

    Some(Rig::new(Settings {
        sftp_server: Some(program),
        ..Settings::default()
    }))
}

/// `name` below the server's root, as the real server takes it: a whole path, with no link in it.
pub(super) fn abs(rig: &Rig, name: &str) -> String {
    let root = fs::canonicalize(rig.h.server.root.path()).expect("the root");

    root.join(name).to_string_lossy().into_owned()
}

#[test]
fn a_rename_never_replaces_a_file_or_a_folder() {
    let Some(rig) = real() else { return };

    rig.h.server.put("up/a", b"a");
    rig.h.server.put("up/b", b"b");
    fs::create_dir_all(rig.on_server("up/folder")).expect("folder");
    fs::create_dir_all(rig.on_server("up/one")).expect("folder");

    for (from, to) in [("a", "b"), ("a", "folder"), ("one", "folder")] {
        let error = rig
            .fs
            .rename(
                &path(&abs(&rig, &format!("up/{from}"))),
                &path(&abs(&rig, &format!("up/{to}"))),
            )
            .expect_err("refused");

        assert_eq!(error.kind(), ErrorKind::AlreadyExists, "{from} onto {to}");
    }

    assert_eq!(fs::read(rig.on_server("up/a")).expect("a"), b"a");
    assert_eq!(fs::read(rig.on_server("up/b")).expect("b"), b"b");

    rig.fs
        .rename(&path(&abs(&rig, "up/a")), &path(&abs(&rig, "up/c")))
        .expect("renamed to a free name");

    assert!(!rig.on_server("up/a").exists());
    assert_eq!(fs::read(rig.on_server("up/c")).expect("c"), b"a");

    let missing = rig
        .fs
        .rename(&path(&abs(&rig, "up/none")), &path(&abs(&rig, "up/d")))
        .expect_err("missing");

    assert_eq!(missing.kind(), ErrorKind::NotFound);
    assert_eq!(
        rig.h.server.counts.renames.load(Ordering::Relaxed),
        0,
        "it was the real server that answered"
    );
}

#[test]
fn an_exclusive_create_is_refused_by_a_file_a_folder_and_a_link_that_points_nowhere() {
    let Some(rig) = real() else { return };

    rig.h.server.put("up/file", b"old");
    fs::create_dir_all(rig.on_server("up/folder")).expect("folder");
    symlink("nowhere", rig.on_server("up/dangling")).expect("link");

    for name in ["file", "folder", "dangling"] {
        let error = rig
            .fs
            .create_new(&path(&abs(&rig, &format!("up/{name}"))), 0o600)
            .err()
            .expect("refused");

        assert_eq!(error.kind(), ErrorKind::AlreadyExists, "{name}");
    }

    assert_eq!(fs::read(rig.on_server("up/file")).expect("file"), b"old", "not touched");
    assert!(
        !rig.on_server("up/nowhere").exists(),
        "nothing was made through the link"
    );

    let made = rig.fs.create_new(&path(&abs(&rig, "up/free")), 0o600).err();

    assert!(made.is_none(), "a free name is made");
}

#[test]
fn a_file_is_flushed_and_has_its_mode_and_time_when_it_ends() {
    let Some(rig) = real() else { return };

    rig.h.server.put("up/keep", b"x");

    let mut writer = open(&*rig.fs, &abs(&rig, "up/file"));
    let content = pattern(300_001);

    write_all(&mut *writer, &content, 50_000);

    let finished = writer.finish(
        &WriteEnd {
            mode: 0o640,
            sync: true,
            ..end()
        },
        &AtomicBool::new(false),
    );

    assert!(finished.meta_set.is_ok());
    assert!(finished.synced, "fsync@openssh.com was answered");
    assert_eq!(meta_of(finished).size, 300_001);
    assert!(fs::read(rig.on_server("up/file")).expect("file") == content);
    assert_mode(&rig.h, "up/file", 0o640);
    assert_eq!(modified(&rig.on_server("up/file")), time());
}

#[test]
fn a_folder_is_given_its_mode_and_time_and_a_link_to_a_folder_leaves_what_it_points_to_alone() {
    let Some(rig) = real() else { return };

    for folder in ["up/folder", "up/target"] {
        fs::create_dir_all(rig.on_server(folder)).expect("folder");
        set_mode(&rig.on_server(folder), 0o700);
        set_times(&rig.on_server(folder));
    }
    symlink("target", rig.on_server("up/link")).expect("link");

    rig.fs
        .set_folder_meta(&path(&abs(&rig, "up/folder")), 0o750, Some(TIME))
        .expect("a folder is given its mode and time");

    assert_mode(&rig.h, "up/folder", 0o750);
    assert_eq!(modified(&rig.on_server("up/folder")), time());

    // What the server does with a link is its own (on Linux it refuses: the mode of a link cannot be set); the folder the
    // link points to is not touched.
    let _ = rig.fs.set_folder_meta(&path(&abs(&rig, "up/link")), 0o755, Some(TIME));

    assert_mode(&rig.h, "up/target", 0o700);
    assert_eq!(modified(&rig.on_server("up/target")), long_ago());
}

#[test]
fn a_file_the_server_has_is_replaced_by_moving_it_aside_and_nothing_of_it_is_left() {
    let Some(mut rig) = real() else { return };

    for kind in [OpKind::Copy, OpKind::Move] {
        rig.h.server.put("up/a.txt", b"old");
        set_mode(&rig.on_server("up/a.txt"), 0o600);
        set_mode(&rig.put_local("a.txt", b"new content"), 0o640);

        let job = rig.start(rig.upload_request(kind, &abs(&rig, "up"), &["a.txt"]));
        let question = rig.answer_conflict(job, Answer::Overwrite);
        let ended = rig.ended(job);

        assert_eq!((question.source.size, question.target.size), (11, 3), "{kind:?}");
        assert_clean(&ended);
        assert_eq!(fs::read(rig.on_server("up/a.txt")).expect("file"), b"new content");
        assert_mode(&rig.h, "up/a.txt", 0o640);
        assert_server_tree(&rig.h, "up", &["a.txt"]);
        assert_eq!(rig.local_tree().is_empty(), kind == OpKind::Move);
    }
}

#[test]
fn a_tree_is_copied_and_then_moved_with_its_bytes_modes_and_times() {
    let Some(mut rig) = real() else { return };

    put_tree(&rig);

    let copied = rig.upload(OpKind::Copy, &abs(&rig, "data"), &["tree", "c.txt"]);

    assert_clean(&copied);
    assert_whole(&rig);
    assert_eq!(rig.local_tree(), TREE);

    fs::remove_dir_all(rig.on_server("data/tree")).expect("removed");
    fs::remove_file(rig.on_server("data/c.txt")).expect("removed");

    let moved = rig.upload(OpKind::Move, &abs(&rig, "data"), &["tree", "c.txt"]);

    assert_clean(&moved);
    assert_whole(&rig);
    assert_eq!(rig.local_tree(), Vec::<String>::new());
}
