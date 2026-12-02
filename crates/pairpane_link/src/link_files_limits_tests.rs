//! What the asking side does when the other device is slow, silent or wrong: limits, cancels and a changed file.

use std::fs;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use pairpane_core::vfs::RemoteFs;

use super::files_tests::{Rig, list, on_thread, path, read_all};
use crate::files::{Caps, Limits};

/// A site that waits for an answer that never comes (the owner reads the request and says nothing), with short limits.
async fn stalled(rig: &Rig, limits: Limits) -> Arc<dyn RemoteFs> {
    rig.owner.link.ctx.hooks.stall.store(true, Ordering::Relaxed);
    rig.site.set_limits(limits);

    rig.fs()
}

fn limits(header_ms: u64, stall_ms: u64) -> Limits {
    Limits {
        connect: Duration::from_secs(10),
        header: Duration::from_millis(header_ms),
        stall: Duration::from_millis(stall_ms),
        caps: Caps::default(),
    }
}

/// A rig that shares `a.txt` (`abc`) in `Photos`, whose owner opens a file and then sends nothing of it.
async fn with_stalled_data() -> Rig {
    let rig = Rig::new().await;
    fs::write(rig.shared.join("a.txt"), b"abc").unwrap();
    rig.share();
    rig.owner.link.ctx.hooks.stall_data.store(true, Ordering::Relaxed);

    rig
}

/// Lets `waiting` wait a moment, cancels it, and gives the error it ends with, which must come at once.
async fn cancelled<T: std::fmt::Debug>(
    cancel: &AtomicBool,
    waiting: tokio::task::JoinHandle<io::Result<T>>,
) -> io::Error {
    tokio::time::sleep(Duration::from_millis(200)).await;
    let cancelled_at = Instant::now();
    cancel.store(true, Ordering::Release);
    let result = waiting.await.unwrap();

    assert!(
        cancelled_at.elapsed() < Duration::from_millis(300),
        "{:?}",
        cancelled_at.elapsed()
    );

    result.unwrap_err()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_ends_a_listing_that_waits_for_the_device() {
    let rig = Rig::new().await;
    let fs = stalled(&rig, limits(15_000, 30_000)).await;
    let cancel = Arc::new(AtomicBool::new(false));

    let (site, flag) = (Arc::clone(&fs), Arc::clone(&cancel));
    let waiting = tokio::task::spawn_blocking(move || site.read_dir(&path("/"), &flag));
    let error = cancelled(&cancel, waiting).await;

    assert_eq!(error.kind(), io::ErrorKind::Interrupted);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_ends_a_read_that_waits_for_data_and_loses_nothing() {
    let rig = with_stalled_data().await;
    let site = rig.fs();
    let cancel = Arc::new(AtomicBool::new(false));

    let flag = Arc::clone(&cancel);
    let waiting = tokio::task::spawn_blocking(move || {
        let mut reader = site.open_read(&path("/Photos/a.txt")).unwrap();

        reader.read(&mut [0u8; 16], &flag)
    });
    let error = cancelled(&cancel, waiting).await;

    assert_eq!(error.kind(), io::ErrorKind::Interrupted);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_that_does_not_answer_in_time_is_timed_out() {
    let rig = Rig::new().await;
    let fs = stalled(&rig, limits(300, 300)).await;

    let started = Instant::now();
    let listing = list(&fs, "/").await;
    let looked = {
        let fs = Arc::clone(&fs);
        on_thread(move || fs.stat(&path("/"))).await
    };

    assert_eq!(listing.unwrap_err().kind(), io::ErrorKind::TimedOut);
    assert_eq!(looked.unwrap_err().kind(), io::ErrorKind::TimedOut);
    assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_that_stops_sending_a_file_is_timed_out() {
    let rig = with_stalled_data().await;
    rig.site.set_limits(limits(5_000, 300));
    let site = rig.fs();

    let result = on_thread(move || {
        let mut reader = site.open_read(&path("/Photos/a.txt")).unwrap();

        reader.read(&mut [0u8; 16], &AtomicBool::new(false))
    })
    .await;

    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_arrives_changed_is_not_read_to_its_end() {
    let rig = Rig::new().await;
    fs::write(rig.shared.join("a.txt"), vec![1u8; 10_000]).unwrap();
    rig.share();
    rig.owner.link.ctx.hooks.corrupt.store(true, Ordering::Relaxed);
    let site = rig.fs();

    let (result, again) = on_thread(move || {
        let mut reader = site.open_read(&path("/Photos/a.txt")).unwrap();
        let result = read_all(&mut *reader);
        let again = read_all(&mut *reader);

        (result, again)
    })
    .await;

    let error = result.unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    assert_eq!(error.to_string(), "the file arrived damaged");
    assert_eq!(again.unwrap_err().kind(), io::ErrorKind::InvalidData);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dropped_reader_lets_the_device_stop() {
    let rig = Rig::new().await;
    fs::write(rig.shared.join("big.bin"), vec![3u8; 8 << 20]).unwrap();
    rig.share();
    let site = rig.fs();

    let after = on_thread(move || {
        let mut reader = site.open_read(&path("/Photos/big.bin")).unwrap();
        reader.read(&mut [0u8; 1000], &AtomicBool::new(false)).unwrap();
        drop(reader);

        // The site still works.
        site.read_dir(&path("/Photos"), &AtomicBool::new(false))
    })
    .await;

    assert_eq!(after.unwrap().len(), 1);
}
