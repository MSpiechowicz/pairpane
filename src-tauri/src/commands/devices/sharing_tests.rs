//! Tests of what a paired device may reach on this computer: the questions are answered by fakes of the dialogs (see
//! `fixtures.rs`), the sharing is the app's real link towards a device paired with it.

use std::path::PathBuf;
use std::sync::atomic::Ordering;

use pairpane_core::model::{IpcErrorCode, ShareAccess, SharingChange};
use tauri::async_runtime::block_on;

use super::convert_tests::NODE_ID;
use super::fixtures::{Answers, PEER_NAME, Rig};
use super::sharing::{add_share, change_sharing, full_access_question, writing_question};
use crate::error::{CommandError, CommandResult};

fn access(rig: &Rig) -> ShareAccess {
    rig.app.sharing(&rig.peer_id()).expect("sharing").access
}

fn set(rig: &Rig, to: ShareAccess, answers: &std::sync::Arc<Answers>) -> CommandResult<ShareAccess> {
    let change = SharingChange::Access { access: to };

    block_on(change_sharing(rig.app.clone(), answers.clone(), rig.peer_id(), change)).map(|sharing| sharing.access)
}

fn said(error: &CommandError) -> String {
    serde_json::to_value(error).expect("json")["message"]
        .as_str()
        .expect("a text")
        .to_owned()
}

fn asked(answers: &Answers) -> usize {
    answers.questions.load(Ordering::SeqCst)
}

fn asked_about_writing(answers: &Answers) -> usize {
    answers.writing_questions.load(Ordering::SeqCst)
}

fn make_writable(rig: &Rig, answers: &std::sync::Arc<Answers>, writable: bool) -> CommandResult<bool> {
    let change = SharingChange::Writable {
        name: "Photos".to_owned(),
        writable,
    };

    block_on(change_sharing(rig.app.clone(), answers.clone(), rig.peer_id(), change))
        .map(|sharing| sharing.folders[0].writable)
}

fn share_photos_read_only(rig: &Rig) {
    let adding = Answers::new(Some(rig.photos.clone()), false);

    block_on(add_share(rig.app.clone(), adding, rig.peer_id(), false)).expect("shared");
}

#[test]
fn a_new_pairing_reaches_the_inbox_only() {
    let rig = Rig::new();

    let sharing = rig.app.sharing(&rig.peer_id()).expect("sharing");

    assert_eq!(sharing.access, ShareAccess::Inbox);
    assert!(sharing.folders.is_empty());
}

#[test]
fn full_access_is_given_only_when_the_user_says_yes() {
    let rig = Rig::new();

    let no = Answers::new(None, false);
    let refused = set(&rig, ShareAccess::Full, &no).expect_err("refused");
    assert_eq!(refused.code(), IpcErrorCode::Forbidden);
    assert_eq!(said(&refused), "Full access was not given.");
    assert_eq!((asked(&no), access(&rig)), (1, ShareAccess::Inbox));

    let yes = Answers::new(None, true);
    assert_eq!(set(&rig, ShareAccess::Full, &yes).expect("given"), ShareAccess::Full);
    assert_eq!((asked(&yes), access(&rig)), (1, ShareAccess::Full));
}

#[test]
fn narrowing_or_keeping_the_access_asks_nothing() {
    let rig = Rig::new();
    let yes = Answers::new(None, true);
    set(&rig, ShareAccess::Full, &yes).expect("given");
    let no = Answers::new(None, false);

    assert_eq!(set(&rig, ShareAccess::Full, &no).expect("kept"), ShareAccess::Full);
    assert_eq!(
        set(&rig, ShareAccess::Folders, &no).expect("narrowed"),
        ShareAccess::Folders
    );
    assert_eq!(
        set(&rig, ShareAccess::Inbox, &no).expect("narrowed"),
        ShareAccess::Inbox
    );
    assert_eq!(asked(&no), 0);

    // From the shared folders it is a widening again.
    set(&rig, ShareAccess::Folders, &no).expect("set");
    assert!(set(&rig, ShareAccess::Full, &no).is_err());
    assert_eq!(asked(&no), 1);
}

#[test]
fn a_folder_is_shared_under_its_name_and_may_be_made_writable_or_removed() {
    let rig = Rig::new();
    let answers = Answers::of(Some(rig.photos.clone()), false, true);

    let shared = block_on(add_share(rig.app.clone(), answers.clone(), rig.peer_id(), true))
        .expect("shared")
        .expect("a folder was picked");

    assert_eq!(shared.folders.len(), 1);
    assert_eq!(shared.folders[0].name, "Photos");
    assert_eq!(PathBuf::from(&shared.folders[0].path), rig.photos);
    assert!(shared.folders[0].writable);
    assert_eq!((asked(&answers), asked_about_writing(&answers)), (0, 1));

    let change = SharingChange::Writable {
        name: "Photos".to_owned(),
        writable: false,
    };
    let sharing = block_on(change_sharing(rig.app.clone(), answers.clone(), rig.peer_id(), change)).expect("changed");
    assert!(!sharing.folders[0].writable);

    let change = SharingChange::Remove {
        name: "Photos".to_owned(),
    };
    let sharing = block_on(change_sharing(rig.app.clone(), answers.clone(), rig.peer_id(), change)).expect("removed");
    assert!(sharing.folders.is_empty());

    let change = SharingChange::Remove {
        name: "Photos".to_owned(),
    };
    let gone = block_on(change_sharing(rig.app.clone(), answers, rig.peer_id(), change)).expect_err("not shared");
    assert_eq!(gone.code(), IpcErrorCode::NotFound);
}

#[test]
fn sharing_a_folder_makes_a_device_that_reached_the_inbox_reach_the_shared_folders() {
    let rig = Rig::new();
    let answers = Answers::new(Some(rig.photos.clone()), false);

    let shared = block_on(add_share(rig.app.clone(), answers, rig.peer_id(), false))
        .expect("shared")
        .expect("a folder was picked");

    assert_eq!(shared.access, ShareAccess::Folders);
    assert_eq!(access(&rig), ShareAccess::Folders);
}

#[test]
fn sharing_a_folder_leaves_full_access_and_the_shared_folders_as_they_are() {
    let rig = Rig::new();
    let answers = Answers::new(Some(rig.photos.clone()), true);
    set(&rig, ShareAccess::Full, &answers).expect("given");

    let shared = block_on(add_share(rig.app.clone(), answers.clone(), rig.peer_id(), false))
        .expect("shared")
        .expect("a folder was picked");
    assert_eq!(shared.access, ShareAccess::Full);

    let narrowed = Answers::new(None, false);
    set(&rig, ShareAccess::Folders, &narrowed).expect("narrowed");
    let more = Answers::new(Some(rig.area.path().join("home")), false);
    let shared = block_on(add_share(rig.app.clone(), more, rig.peer_id(), false))
        .expect("shared")
        .expect("a folder was picked");
    assert_eq!(shared.access, ShareAccess::Folders);
    assert_eq!(shared.folders.len(), 2);
}

#[test]
fn a_cancelled_picker_shares_nothing_and_changes_nothing() {
    let rig = Rig::new();
    let answers = Answers::new(None, false);

    let outcome = block_on(add_share(rig.app.clone(), answers.clone(), rig.peer_id(), false)).expect("no error");

    assert!(outcome.is_none());
    assert_eq!(answers.pickers.load(Ordering::SeqCst), 1);
    let sharing = rig.app.sharing(&rig.peer_id()).expect("sharing");
    assert_eq!((sharing.access, sharing.folders.len()), (ShareAccess::Inbox, 0));
}

#[test]
fn a_folder_that_cannot_be_shared_is_refused_and_the_access_stays() {
    let rig = Rig::new();
    let answers = Answers::new(Some(PathBuf::from("relative/folder")), false);

    let error = block_on(add_share(rig.app.clone(), answers, rig.peer_id(), false)).expect_err("refused");

    assert_eq!(error.code(), IpcErrorCode::InvalidInput);
    assert!(said(&error).contains("cannot be shared"), "{}", said(&error));
    assert_eq!(access(&rig), ShareAccess::Inbox);
}

#[test]
fn a_device_that_is_not_paired_is_refused_before_the_user_is_asked_anything() {
    let rig = Rig::new();
    let stranger = NODE_ID.parse().expect("a node id");
    let answers = Answers::new(Some(rig.photos.clone()), true);

    let picked = block_on(add_share(rig.app.clone(), answers.clone(), stranger, false)).expect_err("refused");
    let change = SharingChange::Access {
        access: ShareAccess::Full,
    };
    let widened = block_on(change_sharing(rig.app.clone(), answers.clone(), stranger, change)).expect_err("refused");

    assert_eq!(
        (picked.code(), widened.code()),
        (IpcErrorCode::NotFound, IpcErrorCode::NotFound)
    );
    assert_eq!((answers.pickers.load(Ordering::SeqCst), asked(&answers)), (0, 0));
}

#[test]
fn adding_a_writable_folder_asks_and_a_no_shares_nothing() {
    let rig = Rig::new();

    let no = Answers::of(Some(rig.photos.clone()), false, false);
    let refused = block_on(add_share(rig.app.clone(), no.clone(), rig.peer_id(), true)).expect_err("refused");

    assert_eq!(refused.code(), IpcErrorCode::Forbidden);
    assert_eq!(said(&refused), "Writing was not allowed.");
    assert_eq!(asked_about_writing(&no), 1);
    let sharing = rig.app.sharing(&rig.peer_id()).expect("sharing");
    assert_eq!((sharing.access, sharing.folders.len()), (ShareAccess::Inbox, 0));

    // A read-only folder asks nothing.
    let read_only = block_on(add_share(rig.app.clone(), no.clone(), rig.peer_id(), false))
        .expect("shared")
        .expect("a folder was picked");
    assert!(!read_only.folders[0].writable);
    assert_eq!(asked_about_writing(&no), 1);
}

#[test]
fn a_cancelled_picker_asks_nothing_about_writing() {
    let rig = Rig::new();
    let answers = Answers::of(None, false, false);

    let outcome = block_on(add_share(rig.app.clone(), answers.clone(), rig.peer_id(), true)).expect("no error");

    assert!(outcome.is_none());
    assert_eq!(asked_about_writing(&answers), 0);
}

#[test]
fn making_a_folder_writable_asks_and_read_only_does_not() {
    let rig = Rig::new();
    share_photos_read_only(&rig);

    let no = Answers::of(None, false, false);
    let refused = make_writable(&rig, &no, true).expect_err("refused");
    assert_eq!(refused.code(), IpcErrorCode::Forbidden);
    assert_eq!(said(&refused), "Writing was not allowed.");
    assert_eq!(asked_about_writing(&no), 1);
    assert!(!rig.app.sharing(&rig.peer_id()).expect("sharing").folders[0].writable);

    // Read-only again, or a folder that is read-only already, asks nothing.
    assert!(!make_writable(&rig, &no, false).expect("kept"));
    assert_eq!(asked_about_writing(&no), 1);

    let yes = Answers::of(None, false, true);
    assert!(make_writable(&rig, &yes, true).expect("given"));
    assert_eq!(asked_about_writing(&yes), 1);

    // A folder that is writable already asks nothing, and neither does taking the right away.
    assert!(make_writable(&rig, &no, true).expect("kept"));
    assert!(!make_writable(&rig, &no, false).expect("taken"));
    assert_eq!(asked_about_writing(&no), 1);
}

#[test]
fn making_a_folder_that_is_not_shared_writable_is_not_found_without_a_question() {
    let rig = Rig::new();
    let answers = Answers::of(None, false, true);

    let error = make_writable(&rig, &answers, true).expect_err("not shared");

    assert_eq!(error.code(), IpcErrorCode::NotFound);
    assert_eq!(asked_about_writing(&answers), 0);
}

#[test]
fn full_access_question_says_it_can_change_and_delete() {
    let question = full_access_question(PEER_NAME);

    assert!(question.contains(PEER_NAME));
    assert!(question.contains("change and delete"), "{question}");
}

#[test]
fn a_folder_swapped_while_the_question_is_open_is_not_made_writable() {
    let rig = Rig::new();
    share_photos_read_only(&rig);
    let other = rig.area.path().join("other").join("Photos");
    std::fs::create_dir_all(&other).expect("folder");

    // While the user reads the question about `Photos`, the page removes it and shares another folder under that name.
    let yes = Answers::of(None, false, true);
    let (app, peer) = (rig.app.clone(), rig.peer_id());
    yes.while_asked(move || {
        let gone = SharingChange::Remove {
            name: "Photos".to_owned(),
        };
        app.set_sharing(&peer, gone).expect("removed");
        app.add_share(&peer, &other, false).expect("shared");
    });

    let refused = make_writable(&rig, &yes, true).expect_err("refused");

    assert_eq!(refused.code(), IpcErrorCode::Forbidden);
    assert_eq!(said(&refused), "Writing was not allowed.");
    let sharing = rig.app.sharing(&rig.peer_id()).expect("sharing");
    assert_eq!(sharing.folders.len(), 1);
    assert_eq!(sharing.folders[0].name, "Photos");
    assert!(sharing.folders[0].path.ends_with("Photos") && sharing.folders[0].path != rig.photos.to_string_lossy());
    assert!(!sharing.folders[0].writable);
}

#[test]
fn a_folder_that_holds_the_app_data_folder_is_warned_about_when_made_writable() {
    let rig = Rig::new();
    let data = rig.photos.join("data");
    std::fs::create_dir_all(&data).expect("folder");

    // Adding: `Photos` holds the data folder, `home` does not.
    let holding = Answers::of(Some(rig.photos.clone()), false, true);
    holding.with_data_dir(data.clone());
    block_on(add_share(rig.app.clone(), holding.clone(), rig.peer_id(), true)).expect("shared");
    assert_eq!(
        (
            asked_about_writing(&holding),
            holding.data_warnings.load(Ordering::SeqCst)
        ),
        (1, 1)
    );

    let apart = Answers::of(Some(rig.area.path().join("home")), false, true);
    apart.with_data_dir(data.clone());
    block_on(add_share(rig.app.clone(), apart.clone(), rig.peer_id(), true)).expect("shared");
    assert_eq!(
        (asked_about_writing(&apart), apart.data_warnings.load(Ordering::SeqCst)),
        (1, 0)
    );

    // Switching a read-only folder to writable.
    assert!(!make_writable(&rig, &holding, false).expect("read-only"));
    assert!(make_writable(&rig, &holding, true).expect("given"));
    assert_eq!(
        (
            asked_about_writing(&holding),
            holding.data_warnings.load(Ordering::SeqCst)
        ),
        (2, 2)
    );
}

#[test]
fn the_question_about_writing_warns_only_for_a_folder_that_holds_the_app_data_folder() {
    let plain = writing_question(PEER_NAME, "/home/me/Photos", false);
    let warned = writing_question(PEER_NAME, "/home/me", true);

    assert!(!plain.contains("Pairpane's own settings"), "{plain}");
    assert!(warned.contains("Pairpane's own settings"), "{warned}");
    assert!(
        warned.starts_with("Let Laptop change and delete files in /home/me?"),
        "{warned}"
    );
}
