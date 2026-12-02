//! What bounds an upload that waits for its device: the window, who may take it up, what removes it, how many there are, and a
//! device that does not know how to take one up.

use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use pairpane_core::model::{ShareAccess, SharingChange, SiteId};
use pretty_assertions::assert_eq;
use serde_json::json;
use tokio::time::timeout;

use super::files_resume_up_tests::{Raw, Said, parked};
use super::files_tests::{Rig, list, on_thread, path};
use super::files_upload_tests::{content, gone, names_in, wait_until};
use super::files_write_tests::{end, with};
use super::tests::Node;
use crate::files::Limits;

/// Starts an upload of `at` that has `have` bytes written, and cuts it: the token.
pub(super) async fn cut_at(rig: &Rig, at: &str, have: usize) -> String {
    let (mut up, token) = Raw::begin(rig, at).await;
    up.data(&content(have)).await;
    up.until_have(have).await;
    up.cut();

    token
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cut_upload_is_removed_when_its_window_is_over() {
    let rig = Rig::new().await;
    rig.share_writable();
    rig.owner.link.ctx.hooks.park_window_ms.store(800, Ordering::Relaxed);

    let token = cut_at(&rig, "/Photos/late.bin", 200_000).await;

    // It waits first (the file is there), and is removed when the window is over.
    parked(&rig, 1).await;
    assert!(rig.shared.join("late.bin").exists());
    gone(&rig.shared.join("late.bin")).await;
    wait_until("nothing waits", || rig.owner.link.ctx.parking.total() == 0).await;
    let mut late = Raw::resume(&rig, "/Photos/late.bin", &token).await;
    assert_eq!(late.said().await, Said::Json(json!({"error": "notFound"})));
}

#[tokio::test(flavor = "multi_thread")]
async fn another_device_cannot_take_an_upload_up_and_leaves_it_as_it_is() {
    let rig = Rig::new().await;
    let other = Node::start("other").await;
    rig.owner.pair_with(&other).await;
    let bytes = content(400_000);

    // The Inbox is where both devices may write, so the path is one the other device could ask for.
    let token = cut_at(&rig, "/Inbox/mine.bin", 262_144).await;
    parked(&rig, 1).await;

    for (token, error) in [
        (token.as_str(), "notFound"),
        ("0000000000000000000000000000000f", "notFound"),
        ("not a token", "invalidInput"),
    ] {
        let request = json!({"op": "resume", "path": "/Inbox/mine.bin", "token": token});
        let mut asked = Raw::open(&other, &rig.owner, request).await;

        assert_eq!(asked.said().await, Said::Json(json!({ "error": error })));
    }

    // The file waits for its own device, untouched, and that device takes it up.
    assert_eq!(fs::metadata(rig.inbox.join("mine.bin")).unwrap().len(), 262_144);
    let mut mine = Raw::resume(&rig, "/Inbox/mine.bin", &token).await;
    assert_eq!(mine.said().await, Said::Json(json!({"resumed": {"have": 262_144}})));
    mine.data(&bytes[262_144..]).await;
    mine.finish(&bytes).await;
    assert!(mine.until_answer().await["written"].is_object());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_parked_file_is_not_removed_or_renamed_and_still_counts_as_taken() {
    let rig = Rig::new().await;
    rig.share_writable();
    let site = rig.fs();

    cut_at(&rig, "/Photos/held.bin", 100_000).await;
    parked(&rig, 1).await;

    let kinds = with(&site, |site| {
        (
            site.remove_file(&path("/Photos/held.bin")).unwrap_err().kind(),
            site.rename(&path("/Photos/held.bin"), &path("/Photos/other.bin"))
                .unwrap_err()
                .kind(),
            site.create_new(&path("/Photos/held.bin"), 0o600)
                .err()
                .map(|error| error.kind()),
        )
    })
    .await;

    assert_eq!(kinds.0, io::ErrorKind::ResourceBusy);
    assert_eq!(kinds.1, io::ErrorKind::ResourceBusy);
    assert_eq!(kinds.2, Some(io::ErrorKind::AlreadyExists));
    assert_eq!(names_in(&rig.shared), ["held.bin"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn unpairing_the_device_removes_what_it_has_parked() {
    let rig = Rig::new().await;
    rig.share_writable();
    cut_at(&rig, "/Photos/gone.bin", 200_000).await;
    parked(&rig, 1).await;

    rig.owner.link.unpair(&rig.viewer.id()).unwrap();

    gone(&rig.shared.join("gone.bin")).await;
    assert_eq!(rig.owner.link.ctx.parking.total(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn shutting_the_service_down_removes_what_waits() {
    let rig = Rig::new().await;
    rig.share_writable();
    cut_at(&rig, "/Photos/down.bin", 200_000).await;
    parked(&rig, 1).await;

    rig.owner.link.shutdown().await;

    gone(&rig.shared.join("down.bin")).await;
    assert_eq!(rig.owner.link.ctx.parking.total(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_of_what_the_device_may_reach_removes_what_it_has_parked_and_a_resume_is_refused() {
    let rig = Rig::new().await;
    rig.share_writable();
    let token = cut_at(&rig, "/Photos/ro.bin", 200_000).await;
    parked(&rig, 1).await;

    rig.set_writable(false);

    gone(&rig.shared.join("ro.bin")).await;
    assert_eq!(rig.owner.link.ctx.parking.total(), 0);
    let mut refused = Raw::resume(&rig, "/Photos/ro.bin", &token).await;
    assert_eq!(refused.said().await, Said::Json(json!({"error": "notFound"})));
    assert_eq!(names_in(&rig.shared), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_of_the_inbox_removes_every_device_s_parked_uploads_and_a_change_for_another_device_none() {
    let rig = Rig::new().await;
    let other = Node::start("other").await;
    rig.owner.pair_with(&other).await;
    let elsewhere = rig.area.path().join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    cut_at(&rig, "/Inbox/in.bin", 200_000).await;
    parked(&rig, 1).await;

    // What another device may reach changes nothing for this one.
    rig.owner
        .link
        .set_sharing(
            &other.id(),
            SharingChange::Access {
                access: ShareAccess::Folders,
            },
        )
        .unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(rig.owner.link.ctx.parking.count(&rig.viewer.id()), 1);
    assert!(rig.inbox.join("in.bin").exists());

    rig.owner.link.set_inbox(Some(&elsewhere)).unwrap();

    gone(&rig.inbox.join("in.bin")).await;
    assert_eq!(rig.owner.link.ctx.parking.total(), 0);
    assert_eq!(names_in(&elsewhere), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_has_at_most_four_uploads_parked_and_the_oldest_goes_first() {
    let rig = Rig::new().await;
    rig.share_writable();

    for index in 0..5 {
        cut_at(&rig, &format!("/Photos/f{index}.bin"), 100_000).await;
        parked(&rig, (index + 1).min(4)).await;
    }

    // The fifth took the place of the first.
    gone(&rig.shared.join("f0.bin")).await;
    assert_eq!(names_in(&rig.shared), ["f1.bin", "f2.bin", "f3.bin", "f4.bin"]);
    assert_eq!(rig.owner.link.ctx.parking.count(&rig.viewer.id()), 4);
    assert_eq!(rig.owner.link.ctx.parking.total(), 4);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_that_has_create_and_not_upload_gets_create_for_the_rest_of_the_session() {
    let rig = Rig::new().await;
    rig.share_writable();
    let hooks = &rig.owner.link.ctx.hooks;
    hooks.no_resume.store(true, Ordering::Relaxed);
    let site = rig.fs();

    let written = with(&site, |site| {
        let never = AtomicBool::new(false);
        let mut first = site.create_new(&path("/Photos/one.bin"), 0o600).unwrap();
        first.write(&content(300_000), &never).unwrap();
        let first = first.finish(&end(0o600, None), &never);

        let mut second = site.create_new(&path("/Photos/two.bin"), 0o600).unwrap();
        second.write(&content(10), &never).unwrap();

        (first, second.finish(&end(0o600, None), &never))
    })
    .await;

    assert_eq!(written.0.meta.unwrap().size, 300_000);
    assert_eq!(written.1.meta.unwrap().size, 10);
    // Asked once: the second upload did not try `upload` again. The device is not an old one, which takes no changes.
    assert_eq!(hooks.uploads_asked.load(Ordering::Relaxed), 1);
    assert_eq!(site.refuses_changes(), None);
    assert_eq!(fs::read(rig.shared.join("one.bin")).unwrap(), content(300_000));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_upload_made_with_create_is_not_taken_up_again_when_its_connection_is_cut() {
    let rig = Rig::new().await;
    rig.share_writable();
    rig.owner.link.ctx.hooks.no_resume.store(true, Ordering::Relaxed);
    rig.site.set_limits(Limits {
        retry: Duration::from_millis(50),
        ..Limits::default()
    });
    let (site, cutting) = (rig.fs(), std::sync::Arc::clone(&rig.site));

    let failure = with(&site, move |site| {
        let never = AtomicBool::new(false);
        let mut writer = site.create_new(&path("/Photos/plain.bin"), 0o600).unwrap();
        writer.write(&content(600_000), &never).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        cutting.sever();

        (0..200).find_map(|_| {
            std::thread::sleep(Duration::from_millis(20));
            writer.write(&content(262_144), &never).err()
        })
    })
    .await;

    // As before: the upload fails with the lost connection, and the device removes the file.
    assert_eq!(failure.unwrap().kind(), io::ErrorKind::ConnectionAborted);
    gone(&rig.shared.join("plain.bin")).await;
    assert_eq!(rig.owner.link.ctx.parking.total(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_writer_whose_device_stays_gone_fails_as_a_lost_connection_and_a_cancel_ends_it_at_once() {
    let rig = Rig::new().await;
    rig.share_writable();
    rig.site.set_limits(Limits {
        connect: Duration::from_millis(300),
        reconnect: Duration::from_millis(800),
        retry: Duration::from_millis(100),
        ..Limits::default()
    });
    let (site, cutting) = (rig.fs(), std::sync::Arc::clone(&rig.site));

    let mut writer = with(&site, |site| {
        let mut writer = site.create_new(&path("/Photos/away.bin"), 0o600).unwrap();
        writer.write(&content(300_000), &AtomicBool::new(false)).unwrap();

        writer
    })
    .await;
    rig.owner.link.shutdown().await;
    cutting.sever();

    let (failure, cancelled) = on_thread(move || {
        let (never, cancel) = (AtomicBool::new(false), AtomicBool::new(false));
        let mut failure = None;

        // The device is not coming back: the pump gives up after its window, and the writer says so.
        for _ in 0..200 {
            failure = writer.write(&content(262_144), &never).err();
            if failure.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }

        cancel.store(true, Ordering::Release);
        let cancelled = writer.write(&content(10), &cancel).err().map(|error| error.kind());

        (failure, cancelled)
    })
    .await;

    assert_eq!(failure.unwrap().kind(), io::ErrorKind::ConnectionAborted);
    assert!(cancelled.is_some());
}

/// Parks a file of the viewer at `at` (on the disk at `file` of the rig) whose removal hangs, as it does when the disk does not
/// answer, makes `change` that ends it, and checks that the change does not wait for the disk, that another device is
/// answered meanwhile, that nothing can take the file up any more, and that the file is removed when the disk answers.
async fn change_with_a_disk_that_hangs(at: &str, file: fn(&Rig) -> PathBuf, change: fn(&Rig)) {
    let rig = Rig::new().await;
    let other = Node::start("other").await;
    rig.owner.pair_with(&other).await;
    rig.share_writable();
    let beside = other
        .link
        .device_site(rig.owner.id(), SiteId(8), "the owner".to_owned())
        .unwrap()
        .fs();
    cut_at(&rig, at, 200_000).await;
    parked(&rig, 1).await;
    let file = file(&rig);
    rig.owner.link.ctx.made.hang_discard.store(true, Ordering::Relaxed);

    let started = Instant::now();
    change(&rig);

    // The locks of the change were not held for the disk: it returned, and the other device is answered.
    assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
    assert!(list(&beside, "/").await.is_ok());
    assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
    assert_eq!(rig.owner.link.ctx.parking.total(), 0);

    // The file is there until the disk answers, and then it goes.
    assert!(file.exists());
    rig.owner.link.ctx.made.hang_discard.store(false, Ordering::Relaxed);
    gone(&file).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_of_what_the_device_may_reach_does_not_wait_for_a_disk_that_hangs() {
    change_with_a_disk_that_hangs(
        "/Photos/hung.bin",
        |rig| rig.shared.join("hung.bin"),
        |rig| rig.set_writable(false),
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn unpairing_the_device_does_not_wait_for_a_disk_that_hangs() {
    change_with_a_disk_that_hangs(
        "/Photos/hung.bin",
        |rig| rig.shared.join("hung.bin"),
        |rig| rig.owner.link.unpair(&rig.viewer.id()).unwrap(),
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_of_the_inbox_does_not_wait_for_a_disk_that_hangs() {
    change_with_a_disk_that_hangs(
        "/Inbox/hung.bin",
        |rig| rig.inbox.join("hung.bin"),
        |rig| {
            let elsewhere = rig.area.path().join("elsewhere");
            fs::create_dir(&elsewhere).unwrap();
            rig.owner.link.set_inbox(Some(&elsewhere)).unwrap();
        },
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn shutting_the_service_down_does_not_wait_long_for_a_disk_that_hangs() {
    let rig = Rig::new().await;
    rig.share_writable();
    cut_at(&rig, "/Photos/stuck.bin", 200_000).await;
    parked(&rig, 1).await;
    rig.owner.link.ctx.made.hang_discard.store(true, Ordering::Relaxed);

    // The service ends after a short wait for the removal, not when the disk answers.
    let started = Instant::now();
    timeout(Duration::from_secs(20), rig.owner.link.shutdown())
        .await
        .unwrap();

    assert!(started.elapsed() < Duration::from_secs(10), "{:?}", started.elapsed());
    assert!(rig.shared.join("stuck.bin").exists());
    rig.owner.link.ctx.made.hang_discard.store(false, Ordering::Relaxed);
    gone(&rig.shared.join("stuck.bin")).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_resume_for_another_path_keeps_its_removal_among_the_calls_the_device_may_have() {
    let rig = Rig::new().await;
    rig.share_writable();
    let (ctx, viewer) = (&rig.owner.link.ctx, rig.viewer.id());
    let mut tokens = Vec::new();
    for index in 0..4 {
        tokens.push(cut_at(&rig, &format!("/Photos/w{index}.bin"), 100_000).await);
    }
    parked(&rig, 4).await;

    // The disk hangs: the removal of each file that was asked for by the wrong path is stuck, and counted.
    ctx.hooks.hang_files.store(true, Ordering::Relaxed);
    ctx.hooks.blocking_wait_ms.store(200, Ordering::Relaxed);
    for (index, token) in tokens.iter().enumerate() {
        let mut wrong = Raw::resume(&rig, "/Photos/elsewhere.bin", token).await;

        assert_eq!(wrong.said().await, Said::Json(json!({"error": "invalidInput"})));
        assert_eq!(ctx.blocking_ops.held(&viewer), index + 1);
    }

    // Nothing is left of what the disk was to give back but the places, which go when the calls return.
    ctx.hooks.hang_files.store(false, Ordering::Relaxed);
    wait_until("the places were given back", || ctx.blocking_ops.held(&viewer) == 0).await;
    wait_until("the files are removed", || names_in(&rig.shared).is_empty()).await;
    assert_eq!(ctx.parking.total(), 0);
}
