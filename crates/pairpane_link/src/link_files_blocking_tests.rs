//! What one device can make this computer's threads for blocking work do: a disk that hangs holds the calls that read it,
//! and a device that keeps asking cannot pile them up.

use std::fs;
use std::io;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use iroh::endpoint::{Connection, RecvStream};
use pairpane_core::model::SiteId;
use pretty_assertions::assert_eq;
use tokio::time::timeout;

use super::files_hostile_tests::connect;
use super::files_tests::{Rig, list, on_thread, path};
use super::files_upload_tests::wait_until;
use super::files_write_tests::with;
use super::tests::Node;
use crate::files::MAX_BLOCKING_PER_DEVICE;
use crate::wire::CLOSE_DONE;

/// How many blocking calls the owner has under way for the viewer.
fn outstanding(rig: &Rig) -> usize {
    rig.owner.link.ctx.blocking_ops.held(&rig.viewer.id())
}

/// Sends a request on a new stream of `conn`.
async fn send(conn: &Connection, request: &str) -> RecvStream {
    let (mut send, recv) = conn.open_bi().await.unwrap();
    let mut bytes = vec![b'J'];
    bytes.extend_from_slice(&(request.len() as u32).to_be_bytes());
    bytes.extend_from_slice(request.as_bytes());
    send.write_all(&bytes).await.unwrap();
    send.finish().unwrap();

    recv
}

/// What the answer on `recv` says, as text, or what happened to the stream.
async fn said(mut recv: RecvStream, within: Duration) -> String {
    match timeout(within, recv.read_to_end(1 << 20)).await {
        Ok(Ok(bytes)) => String::from_utf8_lossy(&bytes).into_owned(),
        Ok(Err(error)) => format!("stream failed: {error}"),
        Err(_) => "no answer".to_owned(),
    }
}

/// A rig that shares a folder with `a.txt` in it, whose disk hangs, and whose answers wait `wait_ms` for it.
async fn hanging(wait_ms: u64) -> Rig {
    let rig = Rig::new().await;
    fs::write(rig.shared.join("a.txt"), b"abc").unwrap();
    rig.share();
    let hooks = &rig.owner.link.ctx.hooks;
    hooks.hang_files.store(true, Ordering::Relaxed);
    hooks.blocking_wait_ms.store(wait_ms, Ordering::Relaxed);

    rig
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_that_does_not_return_is_answered_busy_and_keeps_its_place_until_it_does() {
    let rig = hanging(300).await;
    let hooks = &rig.owner.link.ctx.hooks;
    let site = rig.fs();

    let started = Instant::now();
    let listing = list(&site, "/Photos").await;
    let looked = {
        let site = std::sync::Arc::clone(&site);
        on_thread(move || site.lstat(&path("/Photos/a.txt"))).await
    };

    // The answers do not wait for the disk; the calls that are stuck are still counted.
    assert_eq!(listing.unwrap_err().kind(), io::ErrorKind::ResourceBusy);
    assert_eq!(looked.unwrap_err().kind(), io::ErrorKind::ResourceBusy);
    assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
    assert_eq!(outstanding(&rig), 2);

    hooks.hang_files.store(false, Ordering::Relaxed);
    wait_until("the places of the calls that returned were not given back", || {
        outstanding(&rig) == 0
    })
    .await;
    assert_eq!(list(&site, "/Photos").await.unwrap().len(), 1);
}

/// A change that was held up by a disk that hangs does not land once the device has lost the right to make it, though the
/// request was granted when it was made.
#[tokio::test(flavor = "multi_thread")]
async fn a_change_that_waited_for_the_disk_does_not_land_after_the_folder_became_read_only() {
    let rig = Rig::new().await;
    fs::write(rig.shared.join("a.txt"), b"abc").unwrap();
    fs::write(rig.shared.join("b.txt"), b"abc").unwrap();
    fs::create_dir(rig.shared.join("dir")).unwrap();
    rig.share_writable();
    let hooks = &rig.owner.link.ctx.hooks;
    hooks.hang_files.store(true, Ordering::Relaxed);
    hooks.blocking_wait_ms.store(300, Ordering::Relaxed);
    let site = rig.fs();

    let answers = with(&site, |site| {
        [
            site.remove_file(&path("/Photos/a.txt")).unwrap_err().kind(),
            site.remove_dir(&path("/Photos/dir")).unwrap_err().kind(),
            site.rename(&path("/Photos/b.txt"), &path("/Photos/c.txt"))
                .unwrap_err()
                .kind(),
            site.make_dir(&path("/Photos/new"), 0o755).unwrap_err().kind(),
            site.set_folder_meta(&path("/Photos/dir"), 0o700, None)
                .unwrap_err()
                .kind(),
        ]
    })
    .await;
    assert_eq!(answers, [io::ErrorKind::ResourceBusy; 5]);

    // The grant is taken back while the calls wait; they run when the disk answers again.
    rig.set_writable(false);
    hooks.hang_files.store(false, Ordering::Relaxed);
    wait_until("the calls did not return", || outstanding(&rig) == 0).await;

    assert!(rig.shared.join("a.txt").is_file() && rig.shared.join("b.txt").is_file());
    assert!(rig.shared.join("dir").is_dir());
    assert!(!rig.shared.join("c.txt").exists() && !rig.shared.join("new").exists());
    #[cfg(unix)]
    assert_ne!(super::files_write_tests::mode_of(&rig.shared.join("dir")), 0o700);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_that_connects_floods_and_leaves_again_has_no_more_calls_under_way_than_it_may() {
    let rig = hanging(20_000).await;
    let hooks = &rig.owner.link.ctx.hooks;
    let request = r#"{"op":"readDir","path":"/Photos"}"#;
    let mut most = 0;

    // Until the places are all taken by calls that are stuck, whatever answers come.
    for _ in 0..10 {
        let conn = connect(&rig).await;
        for _ in 0..8 {
            drop(send(&conn, request).await);
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
        most = most.max(outstanding(&rig));
        conn.close(CLOSE_DONE, b"bye");

        if outstanding(&rig) == MAX_BLOCKING_PER_DEVICE {
            break;
        }
    }
    assert_eq!(outstanding(&rig), MAX_BLOCKING_PER_DEVICE);

    // The cycles go on: what is asked now is answered busy at once, and no call is started for it.
    for _ in 0..3 {
        let conn = connect(&rig).await;
        let mut answers = Vec::new();
        for _ in 0..8 {
            answers.push(send(&conn, request).await);
        }
        for recv in answers {
            let answer = said(recv, Duration::from_secs(5)).await;

            assert!(answer.contains("busy"), "{answer}");
        }
        most = most.max(outstanding(&rig));
        conn.close(CLOSE_DONE, b"bye");
    }
    assert_eq!(most, MAX_BLOCKING_PER_DEVICE);

    // Another device is not held up by it (the top is shown from the grant alone), and this one is served again when the
    // calls return.
    let other = Node::start("other").await;
    rig.owner.pair_with(&other).await;
    let other_site = other
        .link
        .device_site(rig.owner.id(), SiteId(8), "the owner".to_owned())
        .unwrap();
    assert_eq!(list(&other_site.fs(), "/").await.unwrap().len(), 1);

    hooks.hang_files.store(false, Ordering::Relaxed);
    wait_until("the places were not given back", || outstanding(&rig) == 0).await;
    let conn = connect(&rig).await;
    let answer = said(
        send(&conn, r#"{"op":"readDir","path":"/Inbox"}"#).await,
        Duration::from_secs(5),
    )
    .await;
    assert!(!answer.contains("error"), "{answer}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_stuck_in_the_system_keeps_its_place_after_the_answer_is_given_up() {
    let rig = Rig::new().await;
    fs::write(rig.shared.join("a.txt"), b"abc").unwrap();
    rig.share();
    let hooks = &rig.owner.link.ctx.hooks;
    hooks.stuck_read.store(true, Ordering::Relaxed);
    hooks.piece_wait_ms.store(200, Ordering::Relaxed);
    let site = rig.fs();

    for _ in 0..MAX_BLOCKING_PER_DEVICE {
        let site = std::sync::Arc::clone(&site);
        let read = on_thread(move || {
            let mut reader = site.open_read(&path("/Photos/a.txt")).unwrap();

            reader.read(&mut [0u8; 16], &std::sync::atomic::AtomicBool::new(false))
        })
        .await;

        assert!(read.is_err());
    }
    assert_eq!(outstanding(&rig), MAX_BLOCKING_PER_DEVICE);

    // No other task is started to read: the next is told the device is busy.
    let refused = {
        let site = std::sync::Arc::clone(&site);
        on_thread(move || site.open_read(&path("/Photos/a.txt")).map(|_| ())).await
    };
    assert_eq!(refused.unwrap_err().kind(), io::ErrorKind::ResourceBusy);
    assert_eq!(outstanding(&rig), MAX_BLOCKING_PER_DEVICE);

    hooks.stuck_read.store(false, Ordering::Relaxed);
    wait_until("the places of the reads that returned were not given back", || {
        outstanding(&rig) == 0
    })
    .await;
    let read = {
        let site = std::sync::Arc::clone(&site);
        on_thread(move || super::files_tests::read_all(&mut *site.open_read(&path("/Photos/a.txt")).unwrap())).await
    };
    assert_eq!(read.unwrap(), b"abc");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_about_a_root_opens_that_root_only_and_the_top_opens_all_of_them() {
    let rig = Rig::new().await;
    for name in ["Music", "Videos"] {
        let folder = rig.area.path().join(name);
        fs::create_dir(&folder).unwrap();
        rig.owner.link.add_share(&rig.viewer.id(), &folder, false).unwrap();
    }
    rig.share();
    let checked = || rig.owner.link.ctx.hooks.roots_checked.load(Ordering::Relaxed);
    let site = rig.fs();

    let before = checked();
    list(&site, "/Photos").await.unwrap();
    let about_one = checked() - before;

    let before = checked();
    let top = list(&site, "/").await.unwrap();
    let about_all = checked() - before;

    assert_eq!((about_one, about_all, top.len()), (1, 4, 4));
}
