//! What becomes of an upload that is cut off in ways that are not clear from the connection: a connection that is
//! closed with no word (what dropping every handle of it does), a device that goes silent, a device that takes the
//! upload up and drops it again, and an upload that cannot be taken up again.

use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use pretty_assertions::assert_eq;
use serde_json::json;
use tokio::time::{Instant, sleep};

use super::files_resume_up_tests::{Raw, Said, parked, writable_rig};
use super::files_tests::{Rig, on_thread, path};
use super::files_upload_tests::{content, gone, names_in, wait_until};
use super::files_write_tests::end;
use crate::files::Limits;
use crate::link::ctx::Ctx;

/// An upload of `name` whose connection is cut, and that is taken up again on a new one, the answer to which is slow
/// (as `slow` makes it, and `ready` ends) by more than the limit the writer waits for it: it lets go of that
/// connection, which is then closed with code 0 and no reason, as every connection that nothing holds is. The file must
/// arrive whole.
async fn taken_up_on_a_connection_that_was_let_go(name: &str, slow: fn(&Ctx), ready: fn(&Ctx)) {
    let rig = writable_rig(Limits {
        header: Duration::from_millis(400),
        ..Limits::default()
    })
    .await;
    let bytes = content(786_432);
    let (site, shared, ctx, cutting, data, at) = (
        rig.fs(),
        rig.shared.clone(),
        Arc::clone(&rig.owner.link.ctx),
        Arc::clone(&rig.site),
        bytes.clone(),
        name.to_owned(),
    );

    let uploading = tokio::spawn(on_thread(move || {
        let never = AtomicBool::new(false);
        let mut writer = site.create_new(&path(&format!("/Photos/{at}")), 0o600).unwrap();

        writer.write(&data[..524_288], &never).unwrap();
        while fs::metadata(shared.join(&at)).map_or(true, |meta| meta.len() < 524_288) {
            std::thread::sleep(Duration::from_millis(10));
        }

        slow(&ctx);
        cutting.sever();
        writer.write(&data[524_288..], &never).unwrap();

        writer.finish(&end(0o640, Some(1_600_000_000)), &never)
    }));

    let ctx = &rig.owner.link.ctx;
    wait_until("the file is asked to be taken up", || {
        ctx.hooks.uploads_asked.load(Ordering::Relaxed) >= 2
    })
    .await;
    sleep(Duration::from_millis(1_200)).await;
    ready(ctx);

    let finished = uploading.await.unwrap();
    assert_eq!(finished.meta.unwrap().size, bytes.len() as u64);
    assert!(fs::read(rig.shared.join(name)).unwrap() == bytes);
    assert_eq!(names_in(&rig.shared), [name]);
    assert_eq!(ctx.parking.total(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_closed_with_no_word_after_a_late_answer_leaves_the_upload_parked() {
    taken_up_on_a_connection_that_was_let_go(
        "late.bin",
        |ctx| ctx.hooks.delay_first_ms.store(1_000, Ordering::Release),
        |_| {},
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_resume_that_is_slow_to_start_when_its_connection_is_let_go_leaves_the_upload_parked() {
    taken_up_on_a_connection_that_was_let_go(
        "slow.bin",
        |ctx| ctx.hooks.hang_files.store(true, Ordering::Release),
        |ctx| ctx.hooks.hang_files.store(false, Ordering::Release),
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_resumable_upload_whose_device_sends_nothing_for_too_long_is_parked_and_taken_up_again() {
    let rig = Rig::new().await;
    rig.share_writable();
    rig.owner.link.ctx.hooks.upload_stall_ms.store(300, Ordering::Relaxed);
    let bytes = content(700_000);

    // The connection stays open and the stream is not reset: the device is silent.
    let (mut up, token) = Raw::begin(&rig, "/Photos/quiet.bin").await;
    up.data(&bytes[..262_144]).await;
    up.until_have(262_144).await;
    parked(&rig, 1).await;
    assert_eq!(fs::metadata(rig.shared.join("quiet.bin")).unwrap().len(), 262_144);

    let mut again = Raw::resume(&rig, "/Photos/quiet.bin", &token).await;
    assert_eq!(again.said().await, Said::Json(json!({"resumed": {"have": 262_144}})));
    again.data(&bytes[262_144..]).await;
    again.finish(&bytes).await;

    assert!(again.until_answer().await["written"].is_object());
    assert_eq!(fs::read(rig.shared.join("quiet.bin")).unwrap(), bytes);
    assert_eq!(rig.owner.link.ctx.parking.total(), 0);
    drop(up);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_create_that_sends_nothing_for_too_long_is_removed_and_not_parked() {
    let rig = Rig::new().await;
    rig.share_writable();
    rig.owner.link.ctx.hooks.upload_stall_ms.store(300, Ordering::Relaxed);

    let mut quiet = Raw::open(
        &rig.viewer,
        &rig.owner,
        json!({"op": "create", "path": "/Photos/c.bin"}),
    )
    .await;
    assert_eq!(quiet.said().await, Said::Json(json!({"created": {}})));
    quiet.data(&content(262_144)).await;

    gone(&rig.shared.join("c.bin")).await;
    assert_eq!(rig.owner.link.ctx.parking.total(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_create_whose_stream_is_reset_to_park_is_removed_and_not_parked() {
    let rig = Rig::new().await;
    rig.share_writable();

    let mut plain = Raw::open(
        &rig.viewer,
        &rig.owner,
        json!({"op": "create", "path": "/Photos/c2.bin"}),
    )
    .await;
    assert_eq!(plain.said().await, Said::Json(json!({"created": {}})));
    plain.data(&content(262_144)).await;
    plain.reset(2);

    gone(&rig.shared.join("c2.bin")).await;
    assert_eq!(rig.owner.link.ctx.parking.total(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_upload_taken_up_and_parked_again_and_again_has_one_timer_and_its_first_deadline() {
    let rig = Rig::new().await;
    rig.share_writable();
    let ctx = &rig.owner.link.ctx;
    let window = Duration::from_millis(6_000);
    ctx.hooks.park_window_ms.store(6_000, Ordering::Relaxed);
    let bytes = content(400_000);

    let (mut up, token) = Raw::begin(&rig, "/Photos/loop.bin").await;
    up.data(&bytes[..300_000]).await;
    up.until_have(300_000).await;
    up.reset(2);
    parked(&rig, 1).await;
    let first = Instant::now();

    // The device takes it up and drops it again 50 times, with nothing more in the file.
    for _ in 0..50 {
        let mut again = Raw::resume(&rig, "/Photos/loop.bin", &token).await;
        assert_eq!(again.said().await, Said::Json(json!({"resumed": {"have": 300_000}})));
        again.reset(2);
        parked(&rig, 1).await;
    }
    assert!(
        first.elapsed() < window,
        "the loop is slower than the window: {:?}",
        first.elapsed()
    );
    assert_eq!(ctx.parking.timers(), (1, 1));

    // It is removed when the window of the first time is over, not a window after the last.
    gone(&rig.shared.join("loop.bin")).await;
    assert!(
        first.elapsed() < window + Duration::from_millis(1_000),
        "{:?}",
        first.elapsed()
    );
    wait_until("nothing waits", || {
        ctx.parking.total() == 0 && ctx.parking.timers().1 == 0
    })
    .await;
    assert_eq!(ctx.parking.timers().0, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_upload_that_has_more_in_its_file_when_it_is_parked_again_gets_a_new_window_from_the_same_timer() {
    let rig = Rig::new().await;
    rig.share_writable();
    let ctx = &rig.owner.link.ctx;
    ctx.hooks.park_window_ms.store(1_500, Ordering::Relaxed);
    let bytes = content(400_000);

    let (mut up, token) = Raw::begin(&rig, "/Photos/more.bin").await;
    up.data(&bytes[..200_000]).await;
    up.until_have(200_000).await;
    up.reset(2);
    parked(&rig, 1).await;
    let first = Instant::now();

    sleep(Duration::from_millis(1_000)).await;
    let mut again = Raw::resume(&rig, "/Photos/more.bin", &token).await;
    assert_eq!(again.said().await, Said::Json(json!({"resumed": {"have": 200_000}})));
    again.data(&bytes[200_000..300_000]).await;
    again.until_have(300_000).await;
    again.reset(2);
    parked(&rig, 1).await;
    let second = Instant::now();

    // Past the first deadline the file is still there, as the progress gave it a window of its own.
    sleep((first + Duration::from_millis(1_900)).saturating_duration_since(Instant::now())).await;
    assert!(rig.shared.join("more.bin").exists());
    assert_eq!(ctx.parking.timers(), (1, 1));

    gone(&rig.shared.join("more.bin")).await;
    assert!(
        second.elapsed() < Duration::from_millis(2_500),
        "{:?}",
        second.elapsed()
    );
}
