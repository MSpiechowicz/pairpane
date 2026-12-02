//! Tests of the transfers and changes on a paired device's folders (see `devices/fixtures.rs`): files go to it and from it,
//! and are renamed, made and deleted in the folders it lets this computer change; a folder it keeps read-only, and the
//! drop box that is its Inbox, change nothing they should not.

use std::path::Path;
use std::sync::{Arc, Mutex};

use pairpane_core::model::{Answer, IpcErrorCode, OpKind, OpsEvent, Outcome, SiteId};
use tauri::async_runtime::block_on;

use super::Ops;
use super::remote_change::{make_folders, rename};
use super::remote_tests::{folder, send, server};
use super::tests::{received, running, wait_for, wait_for_end};
use crate::commands::devices::fixtures::Rig;
use crate::commands::testing::{folder_with, names};
use crate::error::CommandError;

const READ_ONLY: &str = "this folder of the device is read-only";

fn said(error: &CommandError) -> String {
    serde_json::to_value(error).expect("json")["message"]
        .as_str()
        .expect("a text")
        .to_owned()
}

/// The rig with `Photos` shared read-only and a site connected to the device.
fn browsing() -> (Rig, SiteId) {
    let rig = Rig::new();
    rig.peer_shares_photos();
    let site = rig.site();

    (rig, site)
}

/// The rig with `Photos` shared so that this computer may change it, and a site connected to the device.
fn browsing_writable() -> (Rig, SiteId) {
    let rig = Rig::new();
    rig.peer_shares_photos_writable();
    let site = rig.site();

    (rig, site)
}

/// Starts to copy or move `a.txt` of the device's `Photos` (read-only, or `writable`) to a new folder of this computer.
fn take_a_file(kind: OpKind, writable: bool) -> (Ops, Rig, tempfile::TempDir, Arc<Mutex<Vec<OpsEvent>>>) {
    let (ops, target, events) = running();
    let (rig, site) = if writable { browsing_writable() } else { browsing() };
    let to = target.path().to_string_lossy().into_owned();

    send(
        &ops,
        &rig.remotes,
        kind,
        server(site, "/Photos"),
        folder(&to),
        &["a.txt"],
    )
    .expect("queued");

    (ops, rig, target, events)
}

/// The names in `dir`, sorted.
fn names_in(dir: &Path) -> Vec<String> {
    let mut found: Vec<String> = std::fs::read_dir(dir)
        .expect("folder")
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    found.sort();

    found
}

/// The paths and texts of the items that failed in the one job that ended.
fn failures(events: &std::sync::Arc<std::sync::Mutex<Vec<OpsEvent>>>) -> Vec<(String, String)> {
    received(events)
        .into_iter()
        .find_map(|event| match event {
            OpsEvent::Ended { errors, .. } => Some(
                errors
                    .into_iter()
                    .map(|failed| (failed.path, failed.error.message))
                    .collect(),
            ),
            _ => None,
        })
        .unwrap_or_default()
}

#[test]
fn a_file_of_a_device_is_copied_to_this_computer() {
    let (_ops, rig, target, events) = take_a_file(OpKind::Copy, false);

    assert_eq!(wait_for_end(&events), Outcome::Done);
    assert_eq!(
        std::fs::read(target.path().join("a.txt")).expect("file"),
        b"hello from the device\n"
    );
    assert!(rig.photos.join("a.txt").exists());
}

#[test]
fn a_file_is_uploaded_and_moved_to_a_writable_folder_of_a_device() {
    let (rig, site) = browsing_writable();

    for (kind, name) in [(OpKind::Copy, "copied.txt"), (OpKind::Move, "moved.txt")] {
        let (ops, _unused, events) = running();
        let (_source, from) = folder_with(&[(name, b"sent to the device")]);

        send(
            &ops,
            &rig.remotes,
            kind,
            folder(&from),
            server(site, "/Photos"),
            &[name],
        )
        .expect("queued");

        assert_eq!(wait_for_end(&events), Outcome::Done, "{kind:?}");
        assert!(failures(&events).is_empty(), "{kind:?}: {:?}", failures(&events));
        assert_eq!(
            std::fs::read(rig.photos.join(name)).expect("file"),
            b"sent to the device"
        );
        // A copy leaves the original; a move takes it, after the copy on the device was checked.
        assert_eq!(Path::new(&from).join(name).exists(), kind == OpKind::Copy, "{kind:?}");
    }
    assert_eq!(
        names_in(&rig.photos),
        ["a.txt", "copied.txt", "moved.txt"],
        "no temporary file is left"
    );
}

#[test]
fn an_upload_to_a_read_only_folder_changes_nothing() {
    let (rig, site) = browsing();

    for kind in [OpKind::Copy, OpKind::Move] {
        let (ops, _unused, events) = running();
        let (_source, from) = folder_with(&[("up.txt", b"up")]);

        send(
            &ops,
            &rig.remotes,
            kind,
            folder(&from),
            server(site, "/Photos"),
            &["up.txt"],
        )
        .expect("queued");

        // The engine's probe of the folder is refused, so the job fails as a whole before anything is sent.
        match wait_for_end(&events) {
            Outcome::Failed { error } => assert_eq!(error.code, IpcErrorCode::Forbidden, "{kind:?}"),
            other => panic!("{kind:?}: {other:?}"),
        }
        assert!(Path::new(&from).join("up.txt").exists(), "{kind:?}: the original stays");
    }
    assert_eq!(names_in(&rig.photos), ["a.txt"]);
}

#[test]
fn delete_rename_and_new_folder_work_on_a_writable_folder() {
    let (rig, site) = browsing_writable();
    std::fs::write(rig.photos.join("b.txt"), b"b").expect("file");

    let renamed = block_on(rename(
        &rig.remotes,
        site,
        "/Photos".to_owned(),
        "a.txt".to_owned(),
        "c.txt".to_owned(),
    ));
    let made = block_on(make_folders(
        &rig.remotes,
        site,
        "/Photos".to_owned(),
        "new/inner".to_owned(),
    ));

    assert_eq!(renamed.expect("renamed"), ());
    assert_eq!(made.expect("made"), "new");
    assert!(rig.photos.join("new/inner").is_dir());
    assert!(rig.photos.join("c.txt").exists() && !rig.photos.join("a.txt").exists());

    let (ops, _target, events) = running();
    block_on(ops.remote_delete(&rig.remotes, site, "/Photos".to_owned(), names(&["b.txt", "new"]))).expect("queued");
    assert_eq!(wait_for_end(&events), Outcome::Done);
    assert_eq!(names_in(&rig.photos), ["c.txt"]);
}

#[test]
fn deleting_renaming_and_making_folders_in_a_read_only_folder_are_refused_and_change_nothing() {
    let (rig, site) = browsing();

    let renamed = block_on(rename(
        &rig.remotes,
        site,
        "/Photos".to_owned(),
        "a.txt".to_owned(),
        "b.txt".to_owned(),
    ));
    let made = block_on(make_folders(&rig.remotes, site, "/Photos".to_owned(), "new".to_owned()));
    let (ops, _target, events) = running();
    block_on(ops.remote_delete(&rig.remotes, site, "/Photos".to_owned(), names(&["a.txt"]))).expect("queued");
    wait_for_end(&events);

    for error in [renamed.expect_err("refused"), made.expect_err("refused")] {
        assert_ne!(said(&error), "", "{error:?}");
    }
    let failed = failures(&events);
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert!(failed[0].1.contains(READ_ONLY), "{}", failed[0].1);
    assert_eq!(names_in(&rig.photos), ["a.txt"]);
}

#[test]
fn a_move_from_a_device_removes_the_original() {
    let (_ops, rig, target, events) = take_a_file(OpKind::Move, true);

    assert_eq!(wait_for_end(&events), Outcome::Done);
    assert_eq!(
        std::fs::read(target.path().join("a.txt")).expect("file"),
        b"hello from the device\n"
    );
    assert!(!rig.photos.join("a.txt").exists());
}

#[test]
fn a_move_from_a_read_only_folder_copies_and_keeps_the_original() {
    let (_ops, rig, target, events) = take_a_file(OpKind::Move, false);

    wait_for_end(&events);
    assert!(target.path().join("a.txt").exists());
    assert!(
        rig.photos.join("a.txt").exists(),
        "the original of a read-only folder stays"
    );
    assert!(!failures(&events).is_empty());
}

#[test]
fn replacing_in_the_inbox_fails_the_item_and_keeps_the_old_file() {
    let (ops, _unused, events) = running();
    let rig = Rig::new();
    let site = rig.site();
    let inbox = rig.area.path().join("inbox");
    std::fs::create_dir_all(&inbox).expect("the Inbox");
    std::fs::write(inbox.join("a.txt"), b"old").expect("file");
    let (_source, from) = folder_with(&[("a.txt", b"new"), ("b.txt", b"another")]);

    let id = send(
        &ops,
        &rig.remotes,
        OpKind::Copy,
        folder(&from),
        server(site, "/Inbox"),
        &["a.txt", "b.txt"],
    )
    .expect("queued");
    wait_for(&events, |event| matches!(event, OpsEvent::Conflict { .. }));
    ops.engine.answer(id, 1, Answer::Overwrite, false).expect("answered");

    assert_eq!(wait_for_end(&events), Outcome::Done, "the job goes on");
    let failed = failures(&events);
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert_eq!(failed[0].0, "a.txt");
    assert_eq!(std::fs::read(inbox.join("a.txt")).expect("file"), b"old");
    assert_eq!(std::fs::read(inbox.join("b.txt")).expect("file"), b"another");
    assert_eq!(names_in(&inbox), ["a.txt", "b.txt"], "no temporary file is left");
}

#[test]
fn the_inbox_is_made_by_the_first_upload_and_takes_new_files() {
    let (ops, _unused, events) = running();
    let rig = Rig::new();
    let site = rig.site();
    let inbox = rig.area.path().join("inbox");
    assert!(!inbox.exists(), "looking at the device does not make it");
    let (_source, from) = folder_with(&[("a.txt", b"new")]);

    send(
        &ops,
        &rig.remotes,
        OpKind::Copy,
        folder(&from),
        server(site, "/Inbox"),
        &["a.txt"],
    )
    .expect("queued");

    assert_eq!(wait_for_end(&events), Outcome::Done);
    assert!(failures(&events).is_empty(), "{:?}", failures(&events));
    assert_eq!(std::fs::read(inbox.join("a.txt")).expect("file"), b"new");
}
