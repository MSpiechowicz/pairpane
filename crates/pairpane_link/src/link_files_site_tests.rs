//! The site of a paired device as the engine uses it: what it may do, an old device that cannot change anything, the
//! check at connect, and the connection that is made again.

use std::fs;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use pairpane_core::model::SiteId;
use pretty_assertions::assert_eq;

use super::files_tests::{Rig, list, on_thread, path};

#[tokio::test(flavor = "multi_thread")]
async fn a_site_moves_and_changes_by_default() {
    let rig = Rig::new().await;
    let fs = rig.fs();

    assert_eq!((fs.site(), fs.label()), (SiteId(7), "the owner"));
    assert!(fs.can_move());
    assert_eq!(fs.refuses_changes(), None);
    assert!(fs.creates_private());
    // A link is never read: the engine refuses one before it asks.
    assert_eq!(
        fs.read_link(&path("/Inbox/x")).unwrap_err().kind(),
        io::ErrorKind::Unsupported
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_old_device_is_told_by_its_first_answer_and_by_the_check_and_then_nothing_is_queued() {
    let rig = Rig::new().await;
    rig.owner.link.ctx.hooks.old_device.store(true, Ordering::Relaxed);
    let fs = rig.fs();
    let said = "update Pairpane on that device to change its files";

    // Browsing still works, and a device is not known as old until it says so.
    assert!(list(&fs, "/").await.is_ok());
    assert_eq!(fs.refuses_changes(), None);
    let site = Arc::clone(&fs);
    let first = on_thread(move || site.make_dir(&path("/Inbox/new"), 0o755))
        .await
        .unwrap_err();

    assert_eq!(
        (first.kind(), first.to_string().as_str()),
        (io::ErrorKind::Unsupported, said)
    );
    assert_eq!(fs.refuses_changes(), Some(said));
    assert!(!fs.can_move());
    assert_eq!(fs.move_refusal(), said);
    assert!(list(&fs, "/").await.is_ok());

    // Every call that changes something says the same.
    let site = Arc::clone(&fs);
    let errors = on_thread(move || {
        vec![
            site.remove_file(&path("/Inbox/x")).unwrap_err(),
            site.remove_dir(&path("/Inbox/x")).unwrap_err(),
            site.rename(&path("/Inbox/x"), &path("/Inbox/y")).unwrap_err(),
            site.set_folder_meta(&path("/Inbox/x"), 0o755, None).unwrap_err(),
            site.create_new(&path("/Inbox/x"), 0o600).err().unwrap(),
            site.realpath(&path("/Inbox")).unwrap_err(),
        ]
    })
    .await;
    for error in errors {
        assert_eq!(
            (error.kind(), error.to_string().as_str()),
            (io::ErrorKind::Unsupported, said)
        );
    }
    assert!(!rig.inbox.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_check_at_connect_finds_an_old_device_before_anything_is_asked_of_it() {
    let rig = Rig::new().await;
    rig.owner.link.ctx.hooks.old_device.store(true, Ordering::Relaxed);

    let site = Arc::clone(&rig.site);
    let checked = on_thread(move || site.check()).await;

    assert!(checked.is_ok());
    assert_eq!(
        rig.fs().refuses_changes(),
        Some("update Pairpane on that device to change its files")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_that_was_updated_after_it_was_found_old_is_not_old_any_more_when_it_answers_realpath() {
    let rig = Rig::new().await;
    let hooks = &rig.owner.link.ctx.hooks;
    hooks.old_device.store(true, Ordering::Relaxed);
    let site = Arc::clone(&rig.site);
    on_thread(move || site.check()).await.unwrap();
    let fs = rig.fs();
    assert!(fs.refuses_changes().is_some());

    // The other Pairpane is updated: its answer to the question that finds an old one clears the mark.
    hooks.old_device.store(false, Ordering::Relaxed);
    let asked = Arc::clone(&fs);
    let top = on_thread(move || asked.realpath(&path("/"))).await.unwrap();

    assert_eq!(top, path("/"));
    assert_eq!(fs.refuses_changes(), None);
    assert!(fs.can_move());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_check_leaves_a_device_that_takes_changes_alone() {
    let rig = Rig::new().await;

    let site = Arc::clone(&rig.site);
    let checked = on_thread(move || site.check()).await;

    assert!(checked.is_ok());
    assert_eq!(rig.fs().refuses_changes(), None);
    assert!(rig.fs().can_move());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_that_was_closed_is_made_again_and_a_closed_site_stays_closed() {
    let rig = Rig::new().await;
    let fs = rig.fs();
    assert!(list(&fs, "/").await.is_ok());

    rig.site.close_if_idle(Duration::ZERO);
    let again = list(&fs, "/").await;
    let site = Arc::clone(&rig.site);
    let checked = on_thread(move || site.check()).await;
    rig.site.close();
    let after = list(&fs, "/").await;

    assert!(again.is_ok());
    assert!(checked.is_ok());
    assert_eq!(after.unwrap_err().kind(), io::ErrorKind::NotConnected);
}

#[tokio::test(flavor = "multi_thread")]
async fn many_requests_at_once_are_all_answered() {
    let rig = Rig::new().await;
    fs::write(rig.shared.join("a.txt"), b"a").unwrap();
    rig.share();
    let fs = rig.fs();

    let calls: Vec<_> = (0..20)
        .map(|_| {
            let fs = Arc::clone(&fs);

            tokio::task::spawn_blocking(move || fs.read_dir(&path("/Photos"), &AtomicBool::new(false)))
        })
        .collect();

    for call in calls {
        assert_eq!(call.await.unwrap().unwrap().len(), 1);
    }
}
