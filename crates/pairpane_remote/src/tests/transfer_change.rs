//! What an upload needs of a server besides a file's bytes: a rename that does not replace, folders (made, then given their
//! mode and time), a file discarded in the background, and a creation that met a lost connection.

use std::fs;
use std::io::ErrorKind;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use pretty_assertions::assert_eq;

use super::browse::connected;
use super::up_rig::{TIME, assert_mode, end, eventually, meta_of, mode_of, on_disk, open, write_all};
use super::{assert_fixed, path};
use crate::test_server::Settings;

#[test]
fn a_rename_never_replaces_and_says_what_is_missing() {
    let (h, fs) = connected(Settings::default());

    h.server.put("up/a", b"a");
    h.server.put("up/b", b"b");
    fs::create_dir(on_disk(&h, "up/folder")).expect("folder");

    for to in ["b", "folder"] {
        let error = fs
            .rename(&path("/up/a"), &path(&format!("/up/{to}")))
            .expect_err("refused");

        assert_eq!(error.kind(), ErrorKind::AlreadyExists, "{to}");
        assert_fixed(&error, h.server.addr);
    }

    assert_eq!(fs::read(on_disk(&h, "up/a")).expect("a"), b"a");
    assert_eq!(fs::read(on_disk(&h, "up/b")).expect("b"), b"b");

    fs.rename(&path("/up/a"), &path("/up/c")).expect("renamed");

    assert!(!on_disk(&h, "up/a").exists());
    assert_eq!(fs::read(on_disk(&h, "up/c")).expect("c"), b"a");

    let missing = fs.rename(&path("/up/none"), &path("/up/d")).expect_err("missing");

    assert_eq!(missing.kind(), ErrorKind::NotFound);
    assert_eq!(h.server.counts.renames.load(Ordering::Relaxed), 4);
}

#[test]
fn a_written_file_is_put_in_place_by_a_rename_that_leaves_a_name_that_appeared_meanwhile() {
    let (h, fs) = connected(Settings::default());

    h.server.put("up/keep", b"x");

    let mut writer = open(&*fs, "/up/.part");

    write_all(&mut *writer, b"new", 3);
    meta_of(writer.finish(&end(), &AtomicBool::new(false)));

    // Someone else made the name after the caller looked.
    h.server.put("up/target", b"theirs");

    let error = fs.rename(&path("/up/.part"), &path("/up/target")).expect_err("refused");

    assert_eq!(error.kind(), ErrorKind::AlreadyExists);
    assert_eq!(fs::read(on_disk(&h, "up/target")).expect("target"), b"theirs");
    assert_eq!(fs::read(on_disk(&h, "up/.part")).expect("part"), b"new");
}

#[test]
fn a_server_that_replaces_on_rename_is_the_residual_a_caller_cannot_see() {
    let (h, fs) = connected(Settings {
        replacing_rename: true,
        ..Settings::default()
    });

    h.server.put("up/a", b"new");
    h.server.put("up/b", b"theirs");

    fs.rename(&path("/up/a"), &path("/up/b"))
        .expect("replaced, as such a server does");

    assert_eq!(
        fs::read(on_disk(&h, "up/b")).expect("b"),
        b"new",
        "what was there is gone"
    );
}

#[test]
fn a_folder_is_made_once_with_its_mode_and_never_over_something() {
    let (h, fs) = connected(Settings::default());

    h.server.put("up/file", b"x");

    fs.make_dir(&path("/up/new"), 0o700).expect("made");

    assert!(on_disk(&h, "up/new").is_dir());
    assert_mode(&h, "up/new", 0o700);

    for name in ["new", "file"] {
        let error = fs.make_dir(&path(&format!("/up/{name}")), 0o700).expect_err("refused");

        assert_eq!(error.kind(), ErrorKind::AlreadyExists, "{name}");
        assert_fixed(&error, h.server.addr);
    }

    let error = fs.make_dir(&path("/none/deep"), 0o700).expect_err("no parent");

    assert_eq!(error.kind(), ErrorKind::NotFound);
}

#[cfg(unix)]
#[test]
fn a_folder_gets_its_mode_and_time_after_its_contents() {
    let (h, fs) = connected(Settings::default());

    fs.make_dir(&path("/up"), 0o700).expect("made");
    fs.set_folder_meta(&path("/up"), 0o755, Some(TIME)).expect("set");

    let seen = fs.lstat(&path("/up")).expect("lstat").expect("there");

    assert_eq!(seen.modified_ms, Some(i64::from(TIME) * 1000));
    assert_mode(&h, "up", 0o755);

    fs.set_folder_meta(&path("/up"), 0o750, None).expect("mode only");

    assert_eq!(
        fs.lstat(&path("/up")).expect("lstat").expect("there").modified_ms,
        seen.modified_ms
    );
    assert_mode(&h, "up", 0o750);
}

#[cfg(unix)]
#[test]
fn a_link_in_the_place_of_a_folder_is_not_followed_where_the_server_has_lsetstat() {
    let (h, fs) = connected(Settings::default());

    fs::create_dir(on_disk(&h, "elsewhere")).expect("folder");
    std::os::unix::fs::symlink("elsewhere", on_disk(&h, "swapped")).expect("link");

    let before = mode_of(&h, "elsewhere");
    let error = fs
        .set_folder_meta(&path("/swapped"), 0o700, Some(TIME))
        .expect_err("a link is not a folder");

    assert_eq!(error.kind(), ErrorKind::Other);
    assert_eq!(mode_of(&h, "elsewhere"), before, "what the link leads to is as it was");
}

#[cfg(unix)]
#[test]
fn without_lsetstat_a_link_in_the_place_of_a_folder_is_followed_the_residual() {
    let (h, fs) = connected(Settings {
        no_lsetstat: true,
        ..Settings::default()
    });

    fs::create_dir(on_disk(&h, "elsewhere")).expect("folder");
    std::os::unix::fs::symlink("elsewhere", on_disk(&h, "swapped")).expect("link");
    fs.set_folder_meta(&path("/swapped"), 0o700, Some(TIME)).expect("set");

    assert_eq!(mode_of(&h, "elsewhere"), 0o700, "setstat followed the link");
}

#[test]
fn a_file_that_is_discarded_is_removed_in_the_background_and_a_missing_one_is_no_trouble() {
    let (h, fs) = connected(Settings::default());

    h.server.put("up/temp", b"x");

    fs.discard_file(&path("/up/temp")).expect("sent");
    eventually("the file stayed", || !on_disk(&h, "up/temp").exists());

    fs.discard_file(&path("/up/none")).expect("best effort");
}

#[test]
fn a_creation_that_met_a_lost_connection_is_not_repeated_on_a_new_one() {
    let (h, fs) = connected(Settings {
        stalled: vec!["/up/doomed".to_owned()],
        ..Settings::default()
    });

    h.server.put("up/keep", b"x");

    let creating = {
        let fs = Arc::clone(&fs);

        std::thread::spawn(move || fs.create_new(&path("/up/doomed"), 0o600).map(|_| ()))
    };

    std::thread::sleep(Duration::from_millis(300));
    h.server.drop_connections();

    let error = creating.join().expect("joined").expect_err("lost");

    assert_eq!(error.kind(), ErrorKind::ConnectionAborted);
    assert_eq!(
        h.server.counts.connections.load(Ordering::Relaxed),
        1,
        "no new connection for it"
    );
    assert!(!on_disk(&h, "up/doomed").exists());
}
