//! A download from a device that loses its connection half way: it goes on from where it was, and only for the same file.

use std::fs::{self, File};
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

use pairpane_core::vfs::{RemoteFs, RemoteReader};
use pretty_assertions::assert_eq;

use super::files_tests::{Rig, list, on_thread, path, read_all};
use crate::files::Limits;

/// Bytes that tell where they are, so a file joined at the wrong place is not the file.
fn pattern(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8).collect()
}

/// Shares a file of 24 MiB, too much to be on its way when the connection is cut, and gives what is in it.
fn share_big(rig: &Rig) -> Vec<u8> {
    let content = pattern(24 << 20);
    fs::write(rig.shared.join("big.bin"), &content).unwrap();
    rig.share();

    content
}

/// Opens the file and reads the first bytes of it, so it is under way: the reader, and the bytes.
async fn begun(site: Arc<dyn RemoteFs>) -> (Box<dyn RemoteReader>, Vec<u8>) {
    on_thread(move || {
        let mut reader = site.open_read(&path("/Photos/big.bin")).unwrap();
        let mut buf = vec![0u8; 200_000];
        let count = reader.read(&mut buf, &AtomicBool::new(false)).unwrap();
        buf.truncate(count);

        (reader, buf)
    })
    .await
}

/// The owner closes the connections of the viewer, which stays paired and may connect again. It waits until a
/// connection of the viewer is served: after a cut the viewer connects again only when it reads past what it had, and a
/// fast reader may still be on that (nothing would be cut then).
async fn cut(rig: &Rig) {
    let unpaired = &rig.owner.link.ctx.unpaired;
    let started = Instant::now();
    while unpaired.receiver_count() == 0 {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "no connection of the viewer to cut"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    unpaired.send(rig.viewer.id()).unwrap();
}

/// Replaces the file with another by a rename, so the reads that are under way go on with the old one, with the time `at`.
fn replace(rig: &Rig, content: &[u8], at: Option<SystemTime>) {
    let new = rig.shared.join("new.bin");
    fs::write(&new, content).unwrap();
    if let Some(at) = at {
        File::options()
            .write(true)
            .open(&new)
            .unwrap()
            .set_modified(at)
            .unwrap();
    }

    fs::rename(&new, rig.shared.join("big.bin")).unwrap();
}

/// Reads on until the read fails, which it does with the same error every time.
async fn failed(mut reader: Box<dyn RemoteReader>) -> io::Error {
    on_thread(move || {
        let error = read_all(&mut *reader).unwrap_err();
        let again = read_all(&mut *reader).unwrap_err();
        assert_eq!((again.kind(), again.to_string()), (error.kind(), error.to_string()));

        error
    })
    .await
}

fn limits(connect_ms: u64, header_ms: u64, stall_ms: u64) -> Limits {
    Limits {
        connect: Duration::from_millis(connect_ms),
        header: Duration::from_millis(header_ms),
        stall: Duration::from_millis(stall_ms),
        ..Limits::default()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_download_whose_connection_is_cut_goes_on_and_is_the_file() {
    let rig = Rig::new().await;
    let content = share_big(&rig);
    let (reader, mut all) = begun(rig.fs()).await;

    cut(&rig).await;
    let (rest, meta) = on_thread(move || {
        let mut reader = reader;

        (read_all(&mut *reader), reader.meta())
    })
    .await;

    all.extend(rest.unwrap());
    assert!(all == content, "{} bytes read of {}", all.len(), content.len());
    assert_eq!(meta.unwrap().size, content.len() as u64);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_download_that_is_cut_twice_still_ends_with_the_whole_file() {
    let rig = Rig::new().await;
    let content = share_big(&rig);
    let (mut reader, mut all) = begun(rig.fs()).await;

    for _ in 0..2 {
        cut(&rig).await;
        (reader, all) = on_thread(move || {
            let (mut buf, never) = (vec![0u8; 100_000], AtomicBool::new(false));
            let target = all.len() + (3 << 20);

            // Reads past what was buffered, so the loss is met and the read goes on.
            while all.len() < target {
                let count = reader.read(&mut buf, &never).unwrap();
                all.extend_from_slice(&buf[..count]);
            }

            (reader, all)
        })
        .await;
    }
    all.extend(on_thread(move || read_all(&mut *reader)).await.unwrap());

    assert!(all == content, "{} bytes read of {}", all.len(), content.len());
}

/// The file is replaced while the connection is cut, and the read that went on is not a joined one.
async fn assert_not_joined(rig: &Rig, new: &[u8], at: Option<SystemTime>) {
    let (reader, _) = begun(rig.fs()).await;

    replace(rig, new, at);
    cut(rig).await;
    let error = failed(reader).await;

    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    assert_eq!(error.to_string(), "the file arrived damaged");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_of_another_size_after_the_loss_is_not_joined() {
    let rig = Rig::new().await;
    share_big(&rig);

    assert_not_joined(&rig, &pattern((24 << 20) + 7), None).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_of_another_time_after_the_loss_is_not_joined() {
    let rig = Rig::new().await;
    share_big(&rig);
    let long_ago = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);

    assert_not_joined(&rig, &vec![9u8; 24 << 20], Some(long_ago)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_ends_the_wait_for_a_device_that_is_gone() {
    let rig = Rig::new().await;
    share_big(&rig);
    rig.site.set_limits(limits(500, 1_000, 30_000));
    let (mut reader, _) = begun(rig.fs()).await;
    let cancel = Arc::new(AtomicBool::new(false));

    rig.owner.link.shutdown().await;
    let flag = Arc::clone(&cancel);
    let waiting = tokio::task::spawn_blocking(move || {
        let mut buf = vec![0u8; 100_000];

        loop {
            if let Err(error) = reader.read(&mut buf, &flag) {
                return error;
            }
        }
    });
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert!(!waiting.is_finished(), "the read gave up before the window was over");

    let cancelled_at = Instant::now();
    cancel.store(true, Ordering::Release);
    let error = waiting.await.unwrap();

    assert_eq!(error.kind(), io::ErrorKind::Interrupted);
    // Promptly against a window of 30 seconds, with room for a loaded machine.
    assert!(
        cancelled_at.elapsed() < Duration::from_secs(2),
        "{:?}",
        cancelled_at.elapsed()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_that_stays_gone_past_the_window_fails_the_read_as_a_lost_connection() {
    let rig = Rig::new().await;
    share_big(&rig);
    rig.site.set_limits(limits(300, 500, 1_500));
    let (reader, _) = begun(rig.fs()).await;

    rig.owner.link.shutdown().await;
    let started = Instant::now();
    let error = failed(reader).await;

    assert_eq!(error.kind(), io::ErrorKind::ConnectionAborted);
    assert_eq!(error.to_string(), "the connection to the device was lost");
    assert!(
        started.elapsed() >= Duration::from_millis(1_400),
        "{:?}",
        started.elapsed()
    );
    assert!(started.elapsed() < Duration::from_secs(8), "{:?}", started.elapsed());
}

/// Reads the rest of the file in a thread that stops at `cancel`, and gives what it ended with.
fn read_on(
    mut reader: Box<dyn RemoteReader>,
    cancel: Arc<AtomicBool>,
) -> tokio::task::JoinHandle<(Box<dyn RemoteReader>, Vec<u8>, io::Error)> {
    tokio::task::spawn_blocking(move || {
        let (mut buf, mut got) = (vec![0u8; 100_000], Vec::new());

        loop {
            match reader.read(&mut buf, &cancel) {
                Ok(0) => return (reader, got, io::Error::other("the end")),
                Ok(count) => got.extend_from_slice(&buf[..count]),
                Err(error) => return (reader, got, error),
            }
        }
    })
}

/// The read ended at the end of the file (as [`read_on`] says), and what was read is the file.
fn assert_whole(all: &[u8], content: &[u8], error: &io::Error) {
    assert_eq!(error.to_string(), "the end");
    assert!(all == content, "{} bytes read of {}", all.len(), content.len());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_during_the_wait_leaves_the_read_lost_and_a_later_read_goes_on_when_the_device_is_back() {
    let rig = Rig::new().await;
    let content = share_big(&rig);
    rig.site.set_limits(limits(500, 300, 30_000));
    let (reader, mut all) = begun(rig.fs()).await;
    let hooks = &rig.owner.link.ctx.hooks;

    // The device answers nothing for now, and the connection is cut.
    hooks.stall.store(true, Ordering::Relaxed);
    cut(&rig).await;
    let cancel = Arc::new(AtomicBool::new(false));
    let waiting = read_on(reader, Arc::clone(&cancel));
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    assert!(!waiting.is_finished(), "the read gave up while it could still go on");

    cancel.store(true, Ordering::Release);
    let (reader, got, error) = waiting.await.unwrap();
    assert_eq!(error.kind(), io::ErrorKind::Interrupted);
    all.extend(got);

    // The device is back: the read that was cancelled goes on from the same place and is the whole file.
    hooks.stall.store(false, Ordering::Relaxed);
    let (_, got, error) = read_on(reader, Arc::new(AtomicBool::new(false))).await.unwrap();
    all.extend(got);

    assert_whole(&all, &content, &error);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_that_is_busy_for_a_while_after_the_loss_is_tried_again_and_the_read_goes_on() {
    let rig = Rig::new().await;
    let content = share_big(&rig);
    let (reader, mut all) = begun(rig.fs()).await;
    let hooks = &rig.owner.link.ctx.hooks;

    // Opening a file waits for a disk that hangs, and the device answers `busy` after 200 ms.
    hooks.blocking_wait_ms.store(200, Ordering::Relaxed);
    hooks.hang_files.store(true, Ordering::Relaxed);
    cut(&rig).await;
    let waiting = read_on(reader, Arc::new(AtomicBool::new(false)));
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    assert!(
        !waiting.is_finished(),
        "the read gave up on a device that was only busy"
    );

    hooks.hang_files.store(false, Ordering::Relaxed);
    let (_, got, error) = waiting.await.unwrap();
    all.extend(got);

    assert_whole(&all, &content, &error);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_empty_file_is_read_whole_through_the_path_that_can_go_on() {
    let rig = Rig::new().await;
    fs::write(rig.shared.join("empty.bin"), b"").unwrap();
    rig.share();
    let site = rig.fs();

    let read = on_thread(move || {
        let mut reader = site.open_read(&path("/Photos/empty.bin")).unwrap();

        (read_all(&mut *reader), reader.meta())
    })
    .await;

    assert_eq!(read.0.unwrap(), Vec::<u8>::new());
    assert_eq!(read.1.unwrap().size, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn two_readers_that_stop_reading_do_not_hold_up_a_listing_on_the_same_connection() {
    let rig = Rig::new().await;
    share_big(&rig);
    fs::write(rig.shared.join("other.bin"), pattern(24 << 20)).unwrap();
    let site = rig.fs();

    // Both are opened and read from a little, and then left: each lets the device send a window of its file and no
    // more.
    let held = on_thread({
        let site = Arc::clone(&site);

        move || {
            ["/Photos/big.bin", "/Photos/other.bin"].map(|at| {
                let mut reader = site.open_read(&path(at)).unwrap();
                reader.read(&mut [0u8; 1000], &AtomicBool::new(false)).unwrap();

                reader
            })
        }
    })
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;

    let started = Instant::now();
    let listed = tokio::time::timeout(Duration::from_secs(5), list(&site, "/Photos")).await;

    assert!(listed.is_ok_and(|names| names.is_ok()), "the listing did not come");
    assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
    drop(held);
}
