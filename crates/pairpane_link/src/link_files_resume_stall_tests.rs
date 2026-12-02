//! What an upload that stalls, or that is taken up again over and over, does to the connection it is on and to itself:
//! its stream is given up and the device keeps the file, the other calls of the device go on, and a device that takes an
//! upload up and drops it again for ever does not hold the writer.

use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use pretty_assertions::assert_eq;
use serde_json::json;
use tokio::time::timeout;

use super::files_resume_up_tests::{Raw, Said, parked, writable_rig};
use super::files_tests::{Rig, list, on_thread, path};
use super::files_upload_tests::{content, gone};
use super::files_write_tests::{end, upload, with};
use crate::files::Limits;

#[tokio::test(flavor = "multi_thread")]
async fn a_stream_reset_to_park_keeps_the_upload_and_any_other_reset_removes_it() {
    let rig = Rig::new().await;
    rig.share_writable();
    let bytes = content(700_000);

    // The connection stays open: the file is kept because the device said so, not because a connection was lost.
    let (mut up, token) = Raw::begin(&rig, "/Photos/kept.bin").await;
    up.data(&bytes[..400_000]).await;
    up.until_have(400_000).await;
    up.reset(2);
    parked(&rig, 1).await;
    assert_eq!(fs::metadata(rig.shared.join("kept.bin")).unwrap().len(), 400_000);

    let mut again = Raw::resume(&rig, "/Photos/kept.bin", &token).await;
    assert_eq!(again.said().await, Said::Json(json!({"resumed": {"have": 400_000}})));
    again.data(&bytes[400_000..]).await;
    again.finish(&bytes).await;
    assert!(again.until_answer().await["written"].is_object());
    assert_eq!(fs::read(rig.shared.join("kept.bin")).unwrap(), bytes);
    drop(up);

    // Any other code is the device giving the upload up.
    let (mut other, _) = Raw::begin(&rig, "/Photos/other.bin").await;
    other.data(&bytes[..300_000]).await;
    other.until_have(300_000).await;
    other.reset(7);

    gone(&rig.shared.join("other.bin")).await;
    assert_eq!(rig.owner.link.ctx.parking.total(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_upload_that_stalls_gives_up_its_stream_and_not_the_connection_the_other_calls_are_on() {
    let rig = writable_rig(Limits {
        stall: Duration::from_millis(500),
        ..Limits::default()
    })
    .await;
    let site = rig.fs();
    let bytes = content(14 * 1024 * 1024 + 77);

    // Another upload is under way on the connection, with all its frames sent, and stays so while the first one stalls.
    let beside = with(&site, |site| {
        let mut writer = site.create_new(&path("/Photos/beside.bin"), 0o600).unwrap();
        writer.write(&content(524_288), &AtomicBool::new(false)).unwrap();

        writer
    })
    .await;
    let before = rig.site.connection_id();
    assert!(before.is_some());

    let (shared, ctx, stalling) = (rig.shared.clone(), Arc::clone(&rig.owner.link.ctx), Arc::clone(&site));
    let data = bytes.clone();
    let stalled = tokio::spawn(on_thread(move || {
        let never = AtomicBool::new(false);
        let mut writer = stalling.create_new(&path("/Photos/stalled.bin"), 0o600).unwrap();

        writer.write(&data[..1_000_000], &never).unwrap();
        while fs::metadata(shared.join("stalled.bin")).map_or(true, |meta| meta.len() < 500_000) {
            std::thread::sleep(Duration::from_millis(10));
        }

        // The device takes nothing more of this stream for a while, and says nothing, with its connection alive.
        ctx.hooks.black_hole_ms.store(3_000, Ordering::Release);
        for part in data[1_000_000..].chunks(262_144) {
            writer.write(part, &never).unwrap();
        }

        writer.finish(&end(0o640, Some(1_600_000_000)), &never)
    }));

    // Well after the stall limit, while the file waits to be taken up on another stream: the other calls are answered.
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    assert!(list(&site, "/Photos").await.is_ok());
    let made = with(&site, |site| {
        upload(site, "/Photos/plain.bin", &content(300_000), end(0o640, None))
    })
    .await
    .unwrap();
    assert_eq!(made.meta.unwrap().size, 300_000);

    let finished = on_thread(move || {
        let mut beside = beside;

        beside.finish(&end(0o640, None), &AtomicBool::new(false))
    })
    .await;
    assert_eq!(finished.meta.unwrap().size, 524_288);

    let done = stalled.await.unwrap();
    assert_eq!(done.meta.unwrap().size, bytes.len() as u64);
    assert!(fs::read(rig.shared.join("stalled.bin")).unwrap() == bytes);

    // The stalled upload was taken up again (a third upload and a request to resume it at least), on the connection that
    // was there, which nothing closed.
    assert!(ctx_asked(&rig) >= 4, "{}", ctx_asked(&rig));
    assert_eq!(rig.site.connection_id(), before);
    assert_eq!(rig.owner.link.ctx.parking.total(), 0);
}

fn ctx_asked(rig: &Rig) -> usize {
    rig.owner.link.ctx.hooks.uploads_asked.load(Ordering::Relaxed)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_that_takes_an_upload_up_and_drops_it_again_every_time_ends_it_as_one_that_could_not_be_taken_up() {
    let rig = writable_rig(Limits::default()).await;
    let site = rig.fs();
    let (shared, ctx, cutting) = (
        rig.shared.clone(),
        Arc::clone(&rig.owner.link.ctx),
        Arc::clone(&rig.site),
    );
    let cancel = Arc::new(AtomicBool::new(false));
    let stop = Arc::clone(&cancel);

    let ended = timeout(
        Duration::from_secs(20),
        with(&site, move |site| {
            let mut writer = site.create_new(&path("/Photos/loop.bin"), 0o600).unwrap();

            // Whole frames only, all of them written by the device: when it takes the file up again it has all of it.
            writer.write(&content(524_288), &stop).unwrap();
            while fs::metadata(shared.join("loop.bin")).map_or(true, |meta| meta.len() < 524_288) {
                std::thread::sleep(Duration::from_millis(10));
            }

            ctx.hooks.cut_after_resume.store(true, Ordering::Release);
            cutting.sever();

            let started = Instant::now();
            let finished = writer.finish(&end(0o640, None), &stop);

            (finished.meta, started.elapsed())
        }),
    )
    .await;
    let Ok((meta, took)) = ended else {
        // Let the thread go before the test fails.
        cancel.store(true, Ordering::Release);
        panic!("the upload is held for ever by a device that drops it every time");
    };

    let error = meta.unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::ConnectionAborted);
    assert_eq!(
        error.to_string(),
        "the connection to the device was lost and the upload could not be taken up again"
    );
    assert!(took < Duration::from_secs(10), "{took:?}");
    assert!(rig.owner.link.ctx.hooks.uploads_asked.load(Ordering::Relaxed) >= 3);
}
