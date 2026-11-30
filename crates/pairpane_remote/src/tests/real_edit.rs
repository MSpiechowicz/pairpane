//! What saving a file of a server depends on, against the real OpenSSH `sftp-server` (see `real_sftp`): that a file is
//! replaced by moving it aside and keeps its mode, that nothing is written through a link at its name, that a folder the user
//! reached through a link is saved into where it really is, and that a file that changed or went is answered. The tests skip,
//! with a note, on a machine without the program, unless `PAIRPANE_REQUIRE_SFTP_SERVER` is set.

use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::symlink;
use std::path::Path;

use pairpane_core::ops::server_revision;
use pairpane_core::vfs::RemotePath;
use pretty_assertions::assert_eq;

use super::down_rig::{Rig, set_times};
use super::path;
use super::real_sftp::{abs, real};
use super::remote_change::links::put_file_links;
use super::remote_edit::{assert_changed, force_mine, opened, save, saved};
use super::up_rig::{assert_mode, assert_server_tree, set_mode};

/// The server folder `name` (below the server's root) as a path the real server takes.
fn dir(rig: &Rig, name: &str) -> RemotePath {
    path(&abs(rig, name))
}

/// The revision a save over `name` of `up` would be compared with now.
fn revision_of(rig: &Rig, name: &str) -> String {
    server_revision(
        &rig.fs
            .lstat(&dir(rig, &format!("up/{name}")))
            .expect("looked")
            .expect("there"),
    )
}

#[test]
fn a_file_is_replaced_keeps_its_mode_and_leaves_nothing_behind() {
    let Some(rig) = real() else { return };

    rig.h.server.put("up/a.txt", b"old");
    set_mode(&rig.on_server("up/a.txt"), 0o640);
    set_times(&rig.on_server("up/a.txt"));

    let (old, revision) = opened(&*rig.fs, &dir(&rig, "up"), "a.txt").expect("opened");

    assert_eq!(old, b"old");

    let (size, given) = saved(save(
        &*rig.fs,
        &dir(&rig, "up"),
        "a.txt",
        b"new text",
        (&revision, false),
    ));

    assert_eq!(size, 8);
    assert_eq!(fs::read(rig.on_server("up/a.txt")).expect("file"), b"new text");
    assert_mode(&rig.h, "up/a.txt", 0o640);
    assert_server_tree(&rig.h, "up", &["a.txt"]);
    assert_eq!(given, revision_of(&rig, "a.txt"));

    saved(save(&*rig.fs, &dir(&rig, "up"), "a.txt", b"and again", (&given, false)));

    assert_eq!(fs::read(rig.on_server("up/a.txt")).expect("file"), b"and again");
    assert_server_tree(&rig.h, "up", &["a.txt"]);
}

#[test]
fn a_link_at_the_name_is_refused_even_when_the_save_forces_and_neither_it_nor_its_target_is_changed() {
    let Some(rig) = real() else { return };

    put_file_links(&rig.h);

    for force in [false, true] {
        for name in ["link", "dangling"] {
            let error = save(
                &*rig.fs,
                &dir(&rig, "up"),
                name,
                b"through the link",
                ("server-6-none", force),
            )
            .expect_err("refused");

            assert_eq!(error.kind(), ErrorKind::InvalidInput, "{name}, force {force}");
        }
    }

    assert_eq!(
        fs::read_link(rig.on_server("up/link")).expect("link"),
        Path::new("target.txt")
    );
    assert_eq!(
        fs::read_link(rig.on_server("up/dangling")).expect("link"),
        Path::new("nowhere")
    );
    assert_eq!(fs::read(rig.on_server("up/target.txt")).expect("target"), b"target");
    assert!(
        !rig.on_server("up/nowhere").exists(),
        "nothing was made through the link"
    );
    assert_server_tree(&rig.h, "up", &["dangling", "link", "target.txt"]);
}

#[test]
fn a_file_is_read_and_saved_in_a_folder_the_user_reached_through_a_link_where_the_folder_really_is() {
    let Some(rig) = real() else { return };

    rig.h.server.put("real/a.txt", b"old");
    set_times(&rig.on_server("real/a.txt"));
    symlink("real", rig.on_server("linked")).expect("link");

    let through = dir(&rig, "linked");
    let (old, revision) = opened(&*rig.fs, &through, "a.txt").expect("opened through the link");

    assert_eq!(old, b"old");

    saved(save(&*rig.fs, &through, "a.txt", b"new text", (&revision, false)));

    assert_eq!(fs::read(rig.on_server("real/a.txt")).expect("file"), b"new text");
    assert_server_tree(&rig.h, "real", &["a.txt"]);
    assert_eq!(fs::read_link(rig.on_server("linked")).expect("link"), Path::new("real"));
}

#[test]
fn a_file_that_went_is_answered_and_made_again_when_the_save_forces() {
    let Some(rig) = real() else { return };

    rig.h.server.put("up/a.txt", b"old");
    rig.h.server.put("up/other", b"x");

    let (_, revision) = opened(&*rig.fs, &dir(&rig, "up"), "a.txt").expect("opened");

    fs::remove_file(rig.on_server("up/a.txt")).expect("removed");

    assert_changed(&*rig.fs, &dir(&rig, "up"), "a.txt", &revision, true);
    assert_server_tree(&rig.h, "up", &["other"]);

    force_mine(&*rig.fs, &dir(&rig, "up"), "a.txt", &revision);

    assert_eq!(fs::read(rig.on_server("up/a.txt")).expect("file"), b"mine");
    assert_mode(&rig.h, "up/a.txt", 0o644);
    assert_server_tree(&rig.h, "up", &["a.txt", "other"]);
}

#[test]
fn a_file_that_changed_is_answered_and_not_written_unless_the_save_forces() {
    let Some(rig) = real() else { return };

    rig.h.server.put("up/a.txt", b"old");

    let (_, revision) = opened(&*rig.fs, &dir(&rig, "up"), "a.txt").expect("opened");

    fs::write(rig.on_server("up/a.txt"), b"somebody else's text").expect("written");

    assert_changed(&*rig.fs, &dir(&rig, "up"), "a.txt", &revision, false);
    assert_eq!(
        fs::read(rig.on_server("up/a.txt")).expect("file"),
        b"somebody else's text"
    );
    assert_server_tree(&rig.h, "up", &["a.txt"]);

    force_mine(&*rig.fs, &dir(&rig, "up"), "a.txt", &revision);

    assert_eq!(fs::read(rig.on_server("up/a.txt")).expect("file"), b"mine");
    assert_server_tree(&rig.h, "up", &["a.txt"]);
}
