//! Tests of the transfers and changes on a paired device's folders (see `devices/fixtures.rs`): files are copied from it and
//! never moved or changed, and a refusal comes before anything is queued, made or removed.

use pairpane_core::model::{IpcErrorCode, OpKind, Outcome};
use tauri::async_runtime::block_on;

use super::remote_change::{make_folders, rename};
use super::remote_tests::{folder, refused, send, server};
use super::tests::{running, wait_for_end};
use crate::commands::devices::fixtures::Rig;
use crate::commands::testing::names;
use crate::error::CommandError;

const NO_CHANGES: &str = "A paired device does not take changes yet.";

fn said(error: &CommandError) -> String {
    serde_json::to_value(error).expect("json")["message"]
        .as_str()
        .expect("a text")
        .to_owned()
}

/// The rig with `Photos` shared and a site connected to the device.
fn browsing() -> (Rig, pairpane_core::model::SiteId) {
    let rig = Rig::new();
    rig.peer_shares_photos();
    let site = rig.site();

    (rig, site)
}

#[test]
fn a_file_of_a_device_is_copied_to_this_computer() {
    let (ops, target, events) = running();
    let (rig, site) = browsing();
    let to = target.path().to_string_lossy().into_owned();

    send(
        &ops,
        &rig.remotes,
        OpKind::Copy,
        server(site, "/Photos"),
        folder(&to),
        &["a.txt"],
    )
    .expect("queued");

    assert_eq!(wait_for_end(&events), Outcome::Done);
    assert_eq!(
        std::fs::read(target.path().join("a.txt")).expect("file"),
        b"hello from the device\n"
    );
    assert!(rig.photos.join("a.txt").exists());
}

#[test]
fn a_move_from_a_device_is_refused_as_copy_only_and_nothing_is_taken() {
    let (ops, target, _events) = running();
    let (rig, site) = browsing();
    let to = target.path().to_string_lossy().into_owned();

    let result = send(
        &ops,
        &rig.remotes,
        OpKind::Move,
        server(site, "/Photos"),
        folder(&to),
        &["a.txt"],
    );

    assert_eq!(refused(result), IpcErrorCode::CopyOnly);
    assert!(!target.path().join("a.txt").exists());
    assert!(rig.photos.join("a.txt").exists());
}

#[test]
fn an_upload_to_a_device_is_refused_with_its_words_before_a_job_is_queued() {
    let (ops, from, events) = running();
    let (rig, site) = browsing();
    std::fs::write(from.path().join("up.txt"), b"up").expect("file");
    let from = from.path().to_string_lossy().into_owned();

    for kind in [OpKind::Copy, OpKind::Move] {
        let error = send(
            &ops,
            &rig.remotes,
            kind,
            folder(&from),
            server(site, "/Photos"),
            &["up.txt"],
        )
        .expect_err("refused");

        assert_eq!(error.code(), IpcErrorCode::Unsupported, "{kind:?}");
        assert_eq!(said(&error), NO_CHANGES);
    }
    assert!(!rig.photos.join("up.txt").exists());
    assert!(!format!("{:?}", super::tests::received(&events)).contains("Added"));
}

#[test]
fn deleting_renaming_and_making_folders_on_a_device_are_refused_with_its_words_and_change_nothing() {
    let (ops, _target, _events) = running();
    let (rig, site) = browsing();

    let deleted = block_on(ops.remote_delete(&rig.remotes, site, "/Photos".to_owned(), names(&["a.txt"])));
    let renamed = block_on(rename(
        &rig.remotes,
        site,
        "/Photos".to_owned(),
        "a.txt".to_owned(),
        "b.txt".to_owned(),
    ));
    let made = block_on(make_folders(&rig.remotes, site, "/Photos".to_owned(), "new".to_owned()));

    for error in [
        deleted.expect_err("refused"),
        renamed.expect_err("refused"),
        made.expect_err("refused"),
    ] {
        assert_eq!(error.code(), IpcErrorCode::Unsupported);
        assert_eq!(said(&error), NO_CHANGES);
    }
    assert!(rig.photos.join("a.txt").exists());
    assert!(!rig.photos.join("b.txt").exists());
    assert!(!rig.photos.join("new").exists());
}
