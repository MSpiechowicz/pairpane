//! An upload that is cut short on purpose or by what the device took away: it stops, leaves no file, and gives its place back.

use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use pairpane_core::model::ShareAccess;
use pretty_assertions::assert_eq;

use super::files_tests::{Rig, begin_big_read, on_thread, path};
use super::files_upload_tests::{content, gone, names_in, wait_until};
use super::files_write_tests::{end, said, upload, with};

/// Starts an upload to `at`, writes `first` bytes of it, then `revoke`s something, and writes on until the upload fails.
async fn revoked_midway(rig: &Rig, at: &str, on_disk: PathBuf, revoke: impl FnOnce()) -> io::Error {
    let site = rig.fs();
    let at = at.to_owned();

    let mut writer = with(&site, move |site| {
        let mut writer = site.create_new(&path(&at), 0o600).unwrap();
        writer.write(&content(300_000), &AtomicBool::new(false)).unwrap();

        writer
    })
    .await;
    wait_until("the file is made", || on_disk.exists()).await;

    revoke();

    let error = on_thread(move || {
        let never = AtomicBool::new(false);
        let piece = content(262_144);

        for _ in 0..400 {
            if let Err(error) = writer.write(&piece, &never) {
                return Some(error);
            }
            std::thread::sleep(Duration::from_millis(5));
        }

        writer.finish(&end(0o600, None), &never).meta.err()
    })
    .await
    .expect("the upload went on after what the device may do was taken away");

    gone(&on_disk).await;

    error
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_that_becomes_read_only_stops_an_upload_that_is_under_way() {
    let rig = Rig::new().await;
    rig.share_writable();

    let error = revoked_midway(&rig, "/Photos/half.bin", rig.shared.join("half.bin"), || {
        rig.set_writable(false)
    })
    .await;

    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(names_in(&rig.shared), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn taking_back_access_stops_an_upload_that_is_under_way() {
    let rig = Rig::new().await;
    rig.set_access(ShareAccess::Full);

    let error = revoked_midway(&rig, "/Home/half.bin", rig.home.join("half.bin"), || {
        rig.set_access(ShareAccess::Inbox);
    })
    .await;

    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
}

#[tokio::test(flavor = "multi_thread")]
async fn unpairing_stops_an_upload_that_is_under_way() {
    let rig = Rig::new().await;
    rig.share_writable();

    let error = revoked_midway(&rig, "/Photos/half.bin", rig.shared.join("half.bin"), || {
        rig.owner.link.unpair(&rig.viewer.id()).unwrap();
    })
    .await;

    // The device may have said so, or closed the connection (which the writer can see as any of several kinds of a lost
    // connection): either way the upload did not go on, and `revoked_midway` saw the file removed.
    assert_ne!(error.kind(), io::ErrorKind::Interrupted);
}

#[tokio::test(flavor = "multi_thread")]
async fn moving_the_inbox_stops_an_upload_that_is_under_way() {
    let rig = Rig::new().await;
    let elsewhere = rig.area.path().join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();

    let error = revoked_midway(&rig, "/Inbox/half.bin", rig.inbox.join("half.bin"), || {
        rig.owner.link.set_inbox(Some(&elsewhere)).unwrap();
    })
    .await;

    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(names_in(&elsewhere), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_that_changes_its_rights_does_not_cut_a_read_that_is_under_way() {
    let rig = Rig::new().await;
    let (mut reader, first) = begin_big_read(&rig).await;
    rig.set_writable(true);
    rig.set_writable(false);
    rig.set_writable(true);

    let rest = on_thread(move || super::files_tests::read_all(&mut *reader))
        .await
        .unwrap();

    assert_eq!(first + rest.len(), 16 << 20);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_upload_holds_a_blocking_place_of_the_device_until_it_ends() {
    let rig = Rig::new().await;
    rig.share_writable();
    let held = || rig.owner.link.ctx.blocking_ops.held(&rig.viewer.id());
    let site = rig.fs();
    assert_eq!(held(), 0);

    let writer = with(&site, |site| site.create_new(&path("/Photos/held.bin"), 0o600).unwrap()).await;
    assert_eq!(held(), 1);

    drop(writer);

    wait_until("the place goes back", || held() == 0).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_disk_that_hangs_does_not_keep_an_upload_that_was_given_up() {
    let rig = Rig::new().await;
    rig.share_writable();
    rig.owner.link.ctx.hooks.hang_write.store(true, Ordering::Relaxed);
    let held = || rig.owner.link.ctx.blocking_ops.held(&rig.viewer.id());
    let site = rig.fs();

    let writer = with(&site, |site| {
        let mut writer = site.create_new(&path("/Photos/hung.bin"), 0o600).unwrap();
        writer.write(&content(300_000), &AtomicBool::new(false)).unwrap();

        writer
    })
    .await;
    wait_until("the file is made", || rig.shared.join("hung.bin").exists()).await;
    assert_eq!(held(), 1);

    drop(writer);

    // The write that hangs is let go of when the upload is given up, and the file is removed.
    gone(&rig.shared.join("hung.bin")).await;
    wait_until("the place goes back", || held() == 0).await;
}

/// The device keeps sending while the disk hangs, so the frames pile up and the stream waits for the disk: what the device may
/// do is looked at all the same.
#[tokio::test(flavor = "multi_thread")]
async fn an_upload_that_waits_for_a_disk_that_hangs_is_still_taken_away() {
    let rig = Rig::new().await;
    rig.share_writable();
    let hooks = &rig.owner.link.ctx.hooks;
    hooks.hang_write.store(true, Ordering::Relaxed);
    hooks.blocking_wait_ms.store(300, Ordering::Relaxed);
    let site = rig.fs();

    let mut writer = with(&site, |site| {
        site.create_new(&path("/Photos/piled.bin"), 0o600).unwrap()
    })
    .await;
    let sending = tokio::spawn(on_thread(move || {
        let never = AtomicBool::new(false);
        let piece = content(262_144);

        // Until the upload fails: the first frame is held by the disk, two wait in the channel, the next waits on them.
        (0..400).find_map(|_| writer.write(&piece, &never).err())
    }));
    wait_until("the first frame is not being written", || {
        rig.owner.link.ctx.reserved.total() > 0
    })
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;

    rig.set_writable(false);

    let error = tokio::time::timeout(Duration::from_secs(20), sending)
        .await
        .expect("an upload that is waiting for the disk was not taken away")
        .unwrap()
        .expect("the upload went on after what the device may do was taken away");
    hooks.hang_write.store(false, Ordering::Relaxed);

    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    gone(&rig.shared.join("piled.bin")).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_that_cannot_set_the_permissions_is_told_so_with_a_whole_file() {
    let rig = Rig::new().await;
    rig.share_writable();
    rig.owner.link.ctx.hooks.meta_not_set.store(true, Ordering::Relaxed);
    let site = rig.fs();

    let written = with(&site, |site| {
        upload(site, "/Photos/a.txt", b"abc", end(0o640, Some(5))).unwrap()
    })
    .await;

    assert_eq!(written.meta.unwrap().size, 3);
    assert_eq!(
        said(&written.meta_set.unwrap_err()),
        (
            io::ErrorKind::Other,
            "the device did not take the permissions or time".to_owned()
        )
    );
    assert_eq!(fs::read(rig.shared.join("a.txt")).unwrap(), b"abc");
}
