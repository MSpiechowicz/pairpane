//! Tests of `Uploads::check` and `Ops::queue_uploads`: the copies of the items of several folders of this computer into one folder of a paired device
//! (the Inbox that the clipboard sends files to), one job for each folder.

use std::time::Duration;

use pairpane_core::model::{Answer, IpcErrorCode, OpsEvent, Outcome};
use pairpane_core::ops::MAX_JOBS;

use super::inbox_support::{added, names_in, rig_with_an_old_file, upload_to, wait_for_ends};
use super::tests::{running, wait_for};
use crate::commands::devices::fixtures::Rig;
use crate::commands::testing::{folder_with, names};

#[test]
fn each_folder_is_one_job_and_all_the_items_land_in_the_inbox() {
    let (ops, _unused, events) = running();
    let rig = Rig::new();
    let site = rig.site();
    let (_one, first) = folder_with(&[("a.txt", b"one"), ("b.txt", b"two")]);
    let (_two, second) = folder_with(&[("c.txt", b"three")]);

    let jobs = upload_to(
        &ops,
        &rig,
        site,
        "/Inbox",
        vec![(first, names(&["a.txt", "b.txt"])), (second, names(&["c.txt"]))],
    )
    .expect("queued");

    assert_eq!(jobs.len(), 2);
    assert_ne!(jobs[0], jobs[1]);
    assert_eq!(wait_for_ends(&events, 2), [Outcome::Done, Outcome::Done]);
    assert_eq!(added(&events), 2, "both are announced as jobs of the list");
    let inbox = rig.area.path().join("inbox");
    assert_eq!(names_in(&inbox), ["a.txt", "b.txt", "c.txt"]);
    assert_eq!(std::fs::read(inbox.join("c.txt")).expect("file"), b"three");
}

#[test]
fn a_name_that_the_inbox_has_is_asked_about_and_the_old_file_stays() {
    let (ops, _unused, events) = running();
    let (rig, site, inbox) = rig_with_an_old_file();
    let (_source, from) = folder_with(&[("a.txt", b"new")]);

    let jobs = upload_to(&ops, &rig, site, "/Inbox", vec![(from, names(&["a.txt"]))]).expect("queued");
    wait_for(&events, |event| matches!(event, OpsEvent::Conflict { .. }));
    ops.engine.answer(jobs[0], 1, Answer::Skip, false).expect("answered");

    assert_eq!(wait_for_ends(&events, 1), [Outcome::Done]);
    assert_eq!(std::fs::read(inbox.join("a.txt")).expect("file"), b"old");
    assert_eq!(names_in(&inbox), ["a.txt"]);
}

#[test]
fn a_name_that_cannot_be_sent_in_a_later_group_queues_nothing() {
    let (ops, _unused, events) = running();
    let rig = Rig::new();
    let site = rig.site();
    let (_one, first) = folder_with(&[("a.txt", b"one")]);
    let (_two, second) = folder_with(&[]);

    let refused = upload_to(
        &ops,
        &rig,
        site,
        "/Inbox",
        vec![(first, names(&["a.txt"])), (second, names(&["..\\x"]))],
    )
    .expect_err("refused");

    assert_eq!(refused.code(), IpcErrorCode::InvalidInput);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(added(&events), 0, "the first group was not queued either");
    assert!(!rig.area.path().join("inbox").exists());
}

#[test]
fn a_folder_that_is_not_absolute_is_refused_before_anything_is_queued() {
    let (ops, _unused, events) = running();
    let rig = Rig::new();
    let site = rig.site();

    let refused = upload_to(
        &ops,
        &rig,
        site,
        "/Inbox",
        vec![("relative".to_owned(), names(&["a.txt"]))],
    )
    .expect_err("refused");

    assert_eq!(refused.code(), IpcErrorCode::InvalidInput);
    assert_eq!(added(&events), 0);
}

#[test]
fn when_the_engine_refuses_a_job_the_ones_queued_before_it_are_cancelled() {
    let (ops, _unused, events) = running();
    let (rig, site, inbox) = rig_with_an_old_file();
    // Every job finds `a.txt` in the Inbox and waits for the answer, so none ends and the engine fills up: the one that is over
    // the most jobs it holds is refused.
    let sources: Vec<_> = (0..=MAX_JOBS).map(|_| folder_with(&[("a.txt", b"new")])).collect();
    let groups = sources
        .iter()
        .map(|(_, path)| (path.clone(), names(&["a.txt"])))
        .collect();

    let refused = upload_to(&ops, &rig, site, "/Inbox", groups).expect_err("refused");

    assert_eq!(refused.code(), IpcErrorCode::Busy);
    assert_eq!(added(&events), MAX_JOBS, "the jobs before the refused one were queued");
    let ended = wait_for_ends(&events, MAX_JOBS);
    assert!(ended.iter().all(|outcome| *outcome == Outcome::Cancelled), "{ended:?}");
    assert_eq!(std::fs::read(inbox.join("a.txt")).expect("file"), b"old");
}
