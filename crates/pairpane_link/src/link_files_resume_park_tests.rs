//! How a file that waits for its device is parked and removed when things around it go wrong: a change of the sharing
//! of another device at the moment it is parked, a thread for its removal that cannot be made, and a service whose end
//! is cut short.

use std::sync::atomic::Ordering;
use std::time::Duration;

use pairpane_core::model::{ShareAccess, SharingChange};
use pretty_assertions::assert_eq;
use serde_json::json;

use super::files_resume_up_limits_tests::cut_at;
use super::files_resume_up_tests::{Raw, Said, parked};
use super::files_tests::Rig;
use super::files_upload_tests::{gone, names_in, wait_until};
use super::tests::Node;
use crate::files::NO_THREAD;

#[tokio::test(flavor = "multi_thread")]
async fn a_change_of_what_another_device_may_reach_while_a_file_is_parked_does_not_remove_it() {
    let rig = Rig::new().await;
    rig.share_writable();
    let other = Node::start("other").await;
    rig.owner.pair_with(&other).await;
    let hooks = &rig.owner.link.ctx.hooks;

    // The connection is lost, and the task that holds the file is held just before it parks it.
    hooks.hang_park.store(true, Ordering::Release);
    let token = cut_at(&rig, "/Photos/p.bin", 200_000).await;
    tokio::time::sleep(Duration::from_millis(300)).await;

    // What another device may reach changes meanwhile, which is nothing to this one.
    rig.owner
        .link
        .set_sharing(
            &other.id(),
            SharingChange::Access {
                access: ShareAccess::Folders,
            },
        )
        .unwrap();
    hooks.hang_park.store(false, Ordering::Release);

    parked(&rig, 1).await;
    let mut again = Raw::resume(&rig, "/Photos/p.bin", &token).await;
    assert_eq!(again.said().await, Said::Json(json!({"resumed": {"have": 200_000}})));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_of_what_this_device_may_reach_while_its_file_is_parked_removes_it() {
    let rig = Rig::new().await;
    rig.share_writable();
    let hooks = &rig.owner.link.ctx.hooks;

    hooks.hang_park.store(true, Ordering::Release);
    cut_at(&rig, "/Photos/q.bin", 200_000).await;
    tokio::time::sleep(Duration::from_millis(300)).await;

    // The grant goes before the file would have been parked: it is not parked, and not left either.
    rig.set_writable(false);
    hooks.hang_park.store(false, Ordering::Release);

    gone(&rig.shared.join("q.bin")).await;
    assert_eq!(rig.owner.link.ctx.parking.total(), 0);
    assert_eq!(names_in(&rig.shared), Vec::<String>::new());
}

/// Parks a file of the viewer and takes it out of the table, and checks that the file and what was noted of it are gone
/// when the thread that removes files cannot be made, on a thread of the runtime or (`on_plain_thread`) on one without
/// a runtime.
async fn removed_without_a_thread(rig: &Rig, name: &str, on_plain_thread: bool) {
    let ctx = &rig.owner.link.ctx;
    let viewer = rig.viewer.id();
    cut_at(rig, &format!("/Photos/{name}"), 200_000).await;
    parked(rig, 1).await;
    assert_eq!(ctx.made.uploading_count(&viewer), 1);

    let taken = ctx.parking.take_all(&ctx.made);
    let remove = move || {
        NO_THREAD.with(|no| no.set(true));
        drop(taken);
    };

    if on_plain_thread {
        // No runtime on this thread: the files are removed where the removal is asked for, before it returns.
        std::thread::spawn(remove).join().unwrap();
        assert!(!rig.shared.join(name).exists());
    } else {
        remove();
    }

    gone(&rig.shared.join(name)).await;
    wait_until("what was noted of the upload is forgotten", || {
        ctx.made.uploading_count(&viewer) == 0
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn files_are_removed_and_forgotten_on_a_blocking_thread_when_a_thread_for_them_cannot_be_made() {
    let rig = Rig::new().await;
    rig.share_writable();

    removed_without_a_thread(&rig, "t.bin", false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn files_are_removed_and_forgotten_where_it_is_asked_when_there_is_no_thread_and_no_runtime() {
    let rig = Rig::new().await;
    rig.share_writable();

    removed_without_a_thread(&rig, "u.bin", true).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_files_that_waited_go_while_the_end_of_the_service_waits_for_its_peers() {
    let rig = Rig::new().await;
    rig.share_writable();
    cut_at(&rig, "/Photos/quit.bin", 200_000).await;
    parked(&rig, 1).await;
    let hooks = &rig.owner.link.ctx.hooks;

    // The endpoint is slow to close, and the app does not wait for it for long.
    hooks.hang_close.store(true, Ordering::Relaxed);
    let ending = tokio::time::timeout(Duration::from_secs(1), rig.owner.link.shutdown());

    // The files are removed before it is closed, and not only once it is.
    let ended = ending.await;
    assert!(ended.is_err(), "the end of the service did not wait for the endpoint");
    gone(&rig.shared.join("quit.bin")).await;
    assert_eq!(rig.owner.link.ctx.parking.total(), 0);
    hooks.hang_close.store(false, Ordering::Relaxed);
}
