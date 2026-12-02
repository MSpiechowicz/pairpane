//! A device that sends too much, and a device that holds too much: what a listing takes of an answer that is not to be
//! trusted, and what is left of the connection slots when connections are many, ended, or held up.

use std::fs;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use iroh::endpoint::Connection;
use pretty_assertions::assert_eq;
use tokio::time::timeout;

use super::files_tests::{Rig, list, on_thread, path};
use super::tests::closed_with;
use crate::files::{Caps, FILES_ALPN, Limits};
use crate::wire::{CLOSE_BUSY, CLOSE_DONE};

/// A rig whose owner answers every listing with `repeat` pages of `page`, and whose site takes at most `caps`.
async fn flooded(page: Vec<String>, repeat: usize, caps: Caps) -> Rig {
    let rig = Rig::new().await;
    *crate::link::ctx::lock(&rig.owner.link.ctx.hooks.flood) = Some(crate::files::Flood { page, repeat });
    rig.site.set_limits(Limits {
        caps,
        ..Limits::default()
    });

    rig
}

fn names(entries: Vec<pairpane_core::vfs::RemoteEntry>) -> Vec<String> {
    entries.into_iter().map(|entry| entry.name).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_listing_leaves_out_the_names_that_could_not_be_used() {
    let longest = "a".repeat(1024);
    let page = vec![
        "fine.txt".to_owned(),
        "b".repeat(1025),
        "a/b".to_owned(),
        String::new(),
        "..".to_owned(),
        longest.clone(),
    ];
    let rig = flooded(page, 1, Caps::default()).await;

    let listing = list(&rig.fs(), "/").await.unwrap();

    assert_eq!(names(listing), ["fine.txt".to_owned(), longest]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_listing_of_more_entries_than_are_taken_is_refused_whether_or_not_they_are_used() {
    let caps = Caps {
        entries: 100,
        ..Caps::default()
    };

    // Names that are all left out still count, and so does a page with nothing in it.
    for page in [vec!["a/b".to_owned(); 50], Vec::new()] {
        let rig = flooded(page.clone(), 200, caps).await;

        let error = list(&rig.fs(), "/").await.unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::InvalidData, "{page:?}");
        assert_eq!(error.to_string(), "the folder has too many entries");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_listing_whose_names_add_up_to_too_much_is_refused_even_when_they_are_left_out() {
    let caps = Caps {
        name_bytes: 10_000,
        ..Caps::default()
    };

    // Names that are used, and names that are too long to be: both count.
    let within = flooded(vec!["n".repeat(1000); 10], 1, caps).await;
    assert_eq!(list(&within.fs(), "/").await.unwrap().len(), 10);

    for name_len in [1000, 2000] {
        let rig = flooded(vec!["n".repeat(name_len); 11], 1, caps).await;

        let error = list(&rig.fs(), "/").await.unwrap_err();

        assert_eq!(error.to_string(), "the folder is too large to list", "{name_len}");
    }
}

/// A connection of the files protocol from the viewer to the owner.
pub(super) async fn connect(rig: &Rig) -> Connection {
    let ctx = &rig.viewer.link.ctx;

    ctx.endpoint
        .connect(ctx.dial(rig.owner.id(), &rig.owner.target().addrs), FILES_ALPN)
        .await
        .unwrap()
}

/// Whether the owner keeps the connection for a moment, that is, did not close it.
async fn is_kept(conn: &Connection) -> bool {
    timeout(Duration::from_millis(500), conn.closed()).await.is_err()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_has_two_connections_and_a_third_is_turned_away_until_one_ends() {
    let rig = Rig::new().await;

    let first = connect(&rig).await;
    let second = connect(&rig).await;
    let third = connect(&rig).await;

    assert!(is_kept(&first).await && is_kept(&second).await);
    assert_eq!(closed_with(&third).await, CLOSE_BUSY);

    first.close(CLOSE_DONE, b"bye");
    let mut again = None;
    for _ in 0..20 {
        let conn = connect(&rig).await;
        if is_kept(&conn).await {
            again = Some(conn);
            break;
        }
    }

    assert!(
        again.is_some(),
        "the slot of the connection that ended was not given back"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_that_is_turned_away_is_told_so_and_not_that_it_is_unpaired() {
    let rig = Rig::new().await;
    let (_first, _second) = (connect(&rig).await, connect(&rig).await);

    let error = list(&rig.fs(), "/").await.unwrap_err();

    assert_eq!(error.kind(), io::ErrorKind::ResourceBusy);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_that_ends_gives_back_its_slot_while_its_answers_are_held_up() {
    let rig = Rig::new().await;
    rig.owner.link.ctx.hooks.stall.store(true, Ordering::Relaxed);
    let conn = connect(&rig).await;

    // Eight requests that are never answered use up what one connection may have under way.
    let mut streams = Vec::new();
    for _ in 0..8 {
        let (mut send, recv) = conn.open_bi().await.unwrap();
        let request = br#"{"op":"stat","path":"/"}"#;
        let mut bytes = vec![b'J'];
        bytes.extend_from_slice(&(request.len() as u32).to_be_bytes());
        bytes.extend_from_slice(request);
        send.write_all(&bytes).await.unwrap();
        send.finish().unwrap();
        streams.push(recv);
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    conn.close(CLOSE_DONE, b"bye");

    let slots = &rig.owner.link.ctx.connections;
    let started = Instant::now();
    while slots.available_permits() != crate::link::MAX_CONNECTIONS {
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the connection slot is held"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_whose_disk_hangs_is_given_up_and_the_connection_goes_on() {
    let rig = Rig::new().await;
    fs::write(rig.shared.join("a.txt"), b"abc").unwrap();
    rig.share();
    let hooks = &rig.owner.link.ctx.hooks;
    hooks.hang_read.store(true, Ordering::Relaxed);
    hooks.piece_wait_ms.store(300, Ordering::Relaxed);
    rig.site.set_limits(Limits {
        stall: Duration::from_secs(10),
        ..Limits::default()
    });
    let site = rig.fs();

    let started = Instant::now();
    let read = {
        let site = std::sync::Arc::clone(&site);
        on_thread(move || {
            let mut reader = site.open_read(&path("/Photos/a.txt")).unwrap();

            reader.read(&mut [0u8; 16], &AtomicBool::new(false))
        })
        .await
    };
    let given_up_after = started.elapsed();
    hooks.hang_read.store(false, Ordering::Relaxed);

    // The owner gave the answer up (the other device is not left to its own limit), and the site works.
    let error = read.unwrap_err();
    assert_ne!(error.kind(), io::ErrorKind::TimedOut, "{error}");
    assert!(given_up_after < Duration::from_secs(5), "{given_up_after:?}");
    assert_eq!(list(&site, "/Photos").await.unwrap().len(), 1);
}
