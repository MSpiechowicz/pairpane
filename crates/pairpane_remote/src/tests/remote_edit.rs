//! What viewing and editing a file of a server need of it, through a [`Pool`](crate::Pool) against the in-process server:
//! `fetch_server_file` and `save_on_server` of `pairpane_core` over real SFTP. A save puts the new bytes in place with the
//! file's mode, by moving the old file aside; whatever goes wrong, the old file is under its name as it was, nothing is asked
//! twice, and no word says where the server is.

use std::io::{self, ErrorKind};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, SystemTime};

use pairpane_core::model::EditSaved;
use pairpane_core::ops::{Expected, Fetched, fetch_server_file, save_on_server, server_revision};
use pairpane_core::vfs::{RemoteFs, RemotePath};
use pretty_assertions::assert_eq;

use super::browse::connected;
use super::down_rig::{modified, set_times, tree, wait_until};
use super::transfer_fs::pattern;
use super::up_rig::{assert_mode, assert_server_tree_eventually, on_disk, set_mode};
use super::{Harness, assert_fixed, path};
use crate::test_server::Settings;

/// What the editor takes at most, as the app limits it.
const MOST: u64 = 8 * 1024 * 1024;

/// What a save says of a file the server did not take the mode of.
const MODE_NOT_TAKEN: &str = "the server did not take the file's permissions, so it was not saved";

/// What a save says of an old file that may stay under its temporary name.
const OLD_MAYBE: &str = "The old file may stay on the server under a name that starts with .pairpane- and ends with .old, or under its own name, and the new one was not put in place";

/// A file read as the editor reads it: its bytes and its revision.
pub(super) fn opened(fs: &dyn RemoteFs, dir: &RemotePath, name: &str) -> io::Result<(Vec<u8>, String)> {
    match fetch_server_file(fs, dir, name, MOST, |_| Ok(Vec::new()))? {
        Fetched::Read { into, revision, .. } => Ok((into, revision)),
        Fetched::TooLarge { size } => panic!("too large: {size}"),
    }
}

/// Saves `bytes` as the file `name` of `dir`, which the editor opened as its server's own path of the folder says.
pub(super) fn save(
    fs: &dyn RemoteFs,
    dir: &RemotePath,
    name: &str,
    bytes: &[u8],
    (revision, force): (&str, bool),
) -> io::Result<EditSaved> {
    let folder = fs.realpath(dir).expect("the folder's own path");

    save_on_server(
        fs,
        dir,
        name,
        bytes,
        &Expected {
            revision,
            folder: &folder,
            force,
        },
    )
}

/// The size and revision of a save that was done, with no note.
pub(super) fn saved(result: io::Result<EditSaved>) -> (u64, String) {
    match result.expect("saved") {
        EditSaved::Saved { size, revision, note } => {
            assert_eq!(note, None);

            (size, revision)
        }
        other => panic!("not saved: {other:?}"),
    }
}

/// A save of "mine" over `name` that does not force is answered that the file changed (`gone`: it is not there at all).
pub(super) fn assert_changed(fs: &dyn RemoteFs, dir: &RemotePath, name: &str, revision: &str, gone: bool) {
    let answered = save(fs, dir, name, b"mine", (revision, false)).expect("answered");

    assert_eq!(answered, EditSaved::Changed { gone });
}

/// A save of "mine" over `name` that forces, which is done.
pub(super) fn force_mine(fs: &dyn RemoteFs, dir: &RemotePath, name: &str, revision: &str) {
    saved(save(fs, dir, name, b"mine", (revision, true)));
}

/// A server whose folder `up` has `a.txt` of "old", with a time that is no one's now.
fn with_old(settings: Settings) -> (Harness, Arc<dyn RemoteFs>) {
    let (h, fs) = connected(settings);

    h.server.put("up/a.txt", b"old");
    set_times(&on_disk(&h, "up/a.txt"));

    (h, fs)
}

/// A server that never answers a request for `stalled`.
fn stalling(stalled: &str) -> Settings {
    Settings {
        stalled: vec![stalled.to_owned()],
        ..Settings::default()
    }
}

/// A save of `bytes` over `a.txt` of a server like `settings` says, as it was opened, which fails: the error, which says
/// nothing of the server, with the old file under its name as it was, nothing put in place and no temporary file left.
fn failed_save(settings: Settings, bytes: &[u8]) -> io::Error {
    let (h, fs) = with_old(settings);
    let (_, revision) = opened(&*fs, &path("/up"), "a.txt").expect("opened");
    let error = save(&*fs, &path("/up"), "a.txt", bytes, (&revision, false)).expect_err("failed");

    assert_fixed(&error, h.server.addr);
    assert_eq!(std::fs::read(on_disk(&h, "up/a.txt")).expect("file"), b"old");
    assert_eq!(
        h.server.counts.renames.load(Ordering::Relaxed),
        0,
        "nothing was put in place"
    );
    only_the_file(&h);

    error
}

/// Fails when the server holds anything of a save but the file `a.txt` of `up`.
fn only_the_file(h: &Harness) {
    assert_server_tree_eventually(h, "up", &["a.txt"]);
}

#[test]
fn a_file_is_read_whole_with_its_revision_and_one_that_is_too_big_is_told_before_it_is_opened() {
    let (h, fs) = connected(Settings {
        short_reads: Some(4_000),
        ..Settings::default()
    });
    let content = pattern(300_001);

    h.server.put("up/big.bin", &content);

    let Fetched::Read { into, meta, revision } = fetch_server_file(&*fs, &path("/up"), "big.bin", MOST, |size| {
        assert_eq!(size, 300_001, "the writer is made once, knowing the size");

        Ok(Vec::new())
    })
    .expect("read") else {
        panic!("not read");
    };

    assert!(into == content);
    assert_eq!(meta.size, 300_001);
    assert_eq!(revision, server_revision(&meta));
    assert_eq!(
        revision,
        server_revision(&fs.lstat(&path("/up/big.bin")).expect("looked").expect("there"))
    );

    let reads = h.server.counts.reads.load(Ordering::Relaxed);
    let Fetched::TooLarge { size } = fetch_server_file(&*fs, &path("/up"), "big.bin", 1_000, |_| {
        panic!("a file that is too big is not opened")
    })
    .map(|fetched: Fetched<Vec<u8>>| fetched)
    .expect("told") else {
        panic!("read");
    };

    assert_eq!(size, 300_001);
    assert_eq!(h.server.counts.reads.load(Ordering::Relaxed), reads, "nothing was read");
}

#[test]
fn a_read_the_server_fails_in_the_middle_is_an_error_in_fixed_words() {
    let (h, fs) = connected(Settings {
        fail_reads_from: Some(20_000),
        ..Settings::default()
    });

    h.server.put("up/big.bin", &pattern(100_000));

    let error = opened(&*fs, &path("/up"), "big.bin").expect_err("failed");

    assert_fixed(&error, h.server.addr);
    assert_eq!(h.server.counts.connections.load(Ordering::Relaxed), 1);
}

#[test]
fn a_file_is_replaced_with_its_mode_and_the_time_of_now_and_the_revision_it_gives_is_the_servers() {
    let (h, fs) = with_old(Settings::default());

    set_mode(&on_disk(&h, "up/a.txt"), 0o640);

    let (old, revision) = opened(&*fs, &path("/up"), "a.txt").expect("opened");

    assert_eq!(old, b"old");

    let text = pattern(700_001);
    let (size, given) = saved(save(&*fs, &path("/up"), "a.txt", &text, (&revision, false)));

    assert_eq!(size, 700_001);
    assert!(std::fs::read(on_disk(&h, "up/a.txt")).expect("file") == text);
    assert_mode(&h, "up/a.txt", 0o640);

    let age = SystemTime::now()
        .duration_since(modified(&on_disk(&h, "up/a.txt")))
        .expect("not in the future");

    assert!(age < Duration::from_secs(120), "{age:?}");
    assert_eq!(
        given,
        server_revision(&fs.lstat(&path("/up/a.txt")).expect("looked").expect("there"))
    );
    assert_eq!(
        h.server.counts.renames.load(Ordering::Relaxed),
        2,
        "aside, and into place"
    );
    assert_eq!(h.server.counts.removes.load(Ordering::Relaxed), 1, "the old file");
    only_the_file(&h);

    // The revision of the save is the one a second save is compared with: it needs no question.
    saved(save(&*fs, &path("/up"), "a.txt", b"again", (&given, false)));

    assert_eq!(std::fs::read(on_disk(&h, "up/a.txt")).expect("file"), b"again");
    only_the_file(&h);
}

#[test]
fn a_server_without_fsync_still_saves() {
    let (h, fs) = with_old(Settings {
        no_fsync: true,
        ..Settings::default()
    });
    let (_, revision) = opened(&*fs, &path("/up"), "a.txt").expect("opened");

    saved(save(&*fs, &path("/up"), "a.txt", b"new text", (&revision, false)));

    assert_eq!(std::fs::read(on_disk(&h, "up/a.txt")).expect("file"), b"new text");
    assert_eq!(h.server.counts.fsyncs.load(Ordering::Relaxed), 0);
    only_the_file(&h);
}

#[test]
fn a_write_the_server_fails_leaves_the_old_file_as_it_was_and_no_temporary_one() {
    failed_save(
        Settings {
            fail_writes_from: Some(4_096),
            ..Settings::default()
        },
        &pattern(100_000),
    );
}

#[test]
fn a_server_that_does_not_take_the_mode_is_refused_before_anything_is_put_in_place() {
    let error = failed_save(
        Settings {
            refuse_setstat: true,
            ..Settings::default()
        },
        b"new text",
    );

    assert_eq!(error.kind(), ErrorKind::Unsupported);
    assert_eq!(error.to_string(), MODE_NOT_TAKEN);
}

#[test]
fn a_set_aside_the_server_does_not_answer_is_asked_once_and_says_where_the_old_file_may_be() {
    let (h, fs) = with_old(stalling("/up/a.txt"));
    let (_, revision) = opened(&*fs, &path("/up"), "a.txt").expect("opened");

    let saving = {
        let fs = Arc::clone(&fs);

        std::thread::spawn(move || save(&*fs, &path("/up"), "a.txt", b"new text", (&revision, false)))
    };

    wait_until("the set-aside", || h.server.counts.renames.load(Ordering::Relaxed) >= 1);
    h.server.drop_connections();

    let error = saving.join().expect("joined").expect_err("lost");

    assert_eq!(error.kind(), ErrorKind::ConnectionAborted);
    assert_eq!(error.to_string(), OLD_MAYBE);
    assert_fixed(&error, h.server.addr);
    assert_eq!(h.server.counts.renames.load(Ordering::Relaxed), 1, "not asked again");
    assert_eq!(std::fs::read(on_disk(&h, "up/a.txt")).expect("file"), b"old");
    only_the_file(&h);
}

#[test]
fn a_file_that_changed_since_it_was_opened_is_answered_and_nothing_is_made_unless_the_save_forces() {
    let (h, fs) = with_old(Settings::default());
    let (_, revision) = opened(&*fs, &path("/up"), "a.txt").expect("opened");

    // Someone else wrote it meanwhile.
    h.server.put("up/a.txt", b"somebody else's text");

    assert_changed(&*fs, &path("/up"), "a.txt", &revision, false);
    assert_eq!(
        std::fs::read(on_disk(&h, "up/a.txt")).expect("file"),
        b"somebody else's text"
    );
    assert_eq!(h.server.counts.writes.load(Ordering::Relaxed), 0);
    assert_eq!(h.server.counts.renames.load(Ordering::Relaxed), 0);
    only_the_file(&h);

    force_mine(&*fs, &path("/up"), "a.txt", &revision);

    assert_eq!(std::fs::read(on_disk(&h, "up/a.txt")).expect("file"), b"mine");
    only_the_file(&h);
}

#[test]
fn a_file_that_is_gone_is_answered_and_made_again_when_the_save_forces() {
    let (h, fs) = with_old(Settings::default());
    let (_, revision) = opened(&*fs, &path("/up"), "a.txt").expect("opened");

    std::fs::remove_file(on_disk(&h, "up/a.txt")).expect("removed");
    std::fs::write(on_disk(&h, "up/other"), b"x").expect("a file to keep the folder");

    assert_changed(&*fs, &path("/up"), "a.txt", &revision, true);
    assert_eq!(tree(&on_disk(&h, "up")), ["other"]);
    assert_eq!(h.server.counts.writes.load(Ordering::Relaxed), 0);

    let (size, given) = saved(save(&*fs, &path("/up"), "a.txt", b"mine", (&revision, true)));

    assert_eq!(size, 4);
    assert_eq!(std::fs::read(on_disk(&h, "up/a.txt")).expect("file"), b"mine");
    assert_mode(&h, "up/a.txt", 0o644);
    assert_eq!(
        h.server.counts.renames.load(Ordering::Relaxed),
        1,
        "into place, with no set-aside"
    );
    assert_eq!(h.server.counts.removes.load(Ordering::Relaxed), 0);
    assert_eq!(
        given,
        server_revision(&fs.lstat(&path("/up/a.txt")).expect("looked").expect("there"))
    );
    assert_server_tree_eventually(&h, "up", &["a.txt", "other"]);
}
