//! What a device that writes can no longer get past: an old sharing file that said it could write, an end that is slow to
//! arrive, a second stream that renames what is being uploaded, uploads that together fill the disk, a revocation while the
//! device sends nothing, a device whose places are all taken, and an unpairing that closes what is open.

use std::fs;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};

use pairpane_core::model::ShareAccess;
use pairpane_core::vfs::share_root::ShareRoot;
use pretty_assertions::assert_eq;

use super::files_tests::{Rig, begin_big_read, on_thread, path, read_all};
use super::files_upload_tests::{gone, names_in, wait_until};
use super::files_write_tests::{READ_ONLY, end, said, upload, with};
use crate::files::{MAX_BLOCKING_PER_DEVICE, floor};
use crate::sharing::SharingStore;

/// The sharing file of the owner as the build that could only read from a device wrote it: version 1, `writable` kept as
/// it was asked for.
fn with_a_file_of_the_first_version(rig: &Rig) {
    rig.share_writable();
    let file = rig.owner.dir.path().join("link-sharing.json");
    let text = fs::read_to_string(&file).unwrap();
    assert!(text.contains(r#""writable": true"#));
    fs::write(&file, text.replace(r#""version": 2"#, r#""version": 1"#)).unwrap();

    // The service reads the file again, as it does when it starts.
    *rig.owner.link.ctx.sharing() = SharingStore::open(rig.owner.dir.path()).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_of_a_sharing_file_of_the_first_version_refuses_writes_until_it_is_allowed_again() {
    let rig = Rig::new().await;
    with_a_file_of_the_first_version(&rig);
    let site = rig.fs();

    let refused = with(&site, |site| {
        vec![
            site.create_new(&path("/Photos/new.txt"), 0o600).err().unwrap(),
            site.make_dir(&path("/Photos/new"), 0o755).unwrap_err(),
        ]
    })
    .await;

    for error in &refused {
        assert_eq!(said(error), (io::ErrorKind::PermissionDenied, READ_ONLY.to_owned()));
    }
    assert_eq!(names_in(&rig.shared), Vec::<String>::new());

    // Allowed again by the user now, it takes writes.
    rig.set_writable(true);
    with(&site, |site| site.make_dir(&path("/Photos/new"), 0o755).unwrap()).await;
    assert_eq!(names_in(&rig.shared), ["new"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_upload_whose_end_is_slow_to_arrive_is_not_kept_when_the_device_may_not_write_by_then() {
    let rig = Rig::new().await;
    rig.share_writable();
    let hooks = &rig.owner.link.ctx.hooks;
    let site = rig.fs();
    let mut writer = with(&site, |site| site.create_new(&path("/Photos/late.bin"), 0o600).unwrap()).await;

    hooks.hold_end.store(true, Ordering::Relaxed);
    let finishing = tokio::spawn(on_thread(move || {
        let never = AtomicBool::new(false);
        writer.write(&[7u8; 1000], &never).unwrap();

        writer.finish(&end(0o600, None), &never)
    }));
    // The device has sent all of it, and the other side waits at its end.
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    rig.set_access(ShareAccess::Inbox);
    hooks.hold_end.store(false, Ordering::Relaxed);

    let finished = finishing.await.unwrap();

    assert_eq!(finished.meta.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(names_in(&rig.shared), Vec::<String>::new());
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_is_being_uploaded_is_not_renamed_or_removed_through_another_stream() {
    let rig = Rig::new().await;
    rig.share_writable();
    let site = rig.fs();
    let writer = with(&site, |site| {
        let mut writer = site.create_new(&path("/Photos/up.bin"), 0o600).unwrap();
        writer.write(&[1u8; 1000], &AtomicBool::new(false)).unwrap();

        writer
    })
    .await;

    let refused = with(&site, |site| {
        vec![
            site.rename(&path("/Photos/up.bin"), &path("/Photos/moved.bin"))
                .unwrap_err(),
            site.remove_file(&path("/Photos/up.bin")).unwrap_err(),
        ]
    })
    .await;
    for error in &refused {
        assert_eq!(
            said(error),
            (io::ErrorKind::ResourceBusy, "the device is busy; try again".to_owned())
        );
    }
    assert_eq!(names_in(&rig.shared), ["up.bin"]);

    // Given up, it goes by the name it was made under: nothing is left under another.
    drop(writer);
    gone(&rig.shared.join("up.bin")).await;
    assert_eq!(names_in(&rig.shared), Vec::<String>::new());

    // A file that is whole is the device's like any: it is renamed at once.
    with(&site, |site| {
        upload(site, "/Photos/whole.bin", b"w", end(0o600, None))
            .unwrap()
            .meta
            .unwrap();
        site.rename(&path("/Photos/whole.bin"), &path("/Photos/moved.bin"))
            .unwrap();
    })
    .await;
    assert_eq!(names_in(&rig.shared), ["moved.bin"]);
}

/// How much free space the share's disk must keep, and the room above it that a test gives the disk.
fn floor_of(rig: &Rig) -> u64 {
    let (_, total) = ShareRoot::open(&rig.shared).unwrap().free_space().unwrap();

    floor(total)
}

#[tokio::test(flavor = "multi_thread")]
async fn uploads_that_run_together_cannot_jointly_take_the_disk_below_the_floor() {
    let rig = Rig::new().await;
    rig.share_writable();
    let hooks = &rig.owner.link.ctx.hooks;
    let site = rig.fs();
    // Room for one frame of 256 KiB above the floor, and not for two.
    hooks.free_space.store(floor_of(&rig) + 300 * 1024, Ordering::Relaxed);
    let frame = vec![5u8; 256 * 1024];
    let (mut first, mut second) = with(&site, |site| {
        (
            site.create_new(&path("/Photos/first.bin"), 0o600).unwrap(),
            site.create_new(&path("/Photos/second.bin"), 0o600).unwrap(),
        )
    })
    .await;

    // The first frame is on its way to the disk (the disk hangs) when the second comes.
    hooks.hang_write.store(true, Ordering::Relaxed);
    let data = frame.clone();
    first = on_thread(move || {
        first.write(&data, &AtomicBool::new(false)).unwrap();

        first
    })
    .await;
    wait_until("the first frame is not being written", || {
        rig.owner.link.ctx.reserved.total() == frame.len() as u64
    })
    .await;
    let mut second = on_thread(move || {
        let _ = second.write(&frame, &AtomicBool::new(false));

        second
    })
    .await;
    wait_until("the second upload was not refused", || {
        !rig.shared.join("second.bin").exists()
    })
    .await;
    hooks.hang_write.store(false, Ordering::Relaxed);

    let refused = on_thread(move || second.finish(&end(0o600, None), &AtomicBool::new(false))).await;
    assert_eq!(refused.meta.unwrap_err().kind(), io::ErrorKind::StorageFull);

    let finished = on_thread(move || first.finish(&end(0o600, None), &AtomicBool::new(false))).await;

    assert!(finished.meta.is_ok());
    assert_eq!(names_in(&rig.shared), ["first.bin"]);
    wait_until("what was reserved was not given back", || {
        rig.owner.link.ctx.reserved.total() == 0
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_is_not_made_on_a_disk_that_is_below_the_floor() {
    let rig = Rig::new().await;
    rig.share_writable();
    let site = rig.fs();

    rig.owner.link.ctx.hooks.free_space.store(1, Ordering::Relaxed);
    let refused = with(&site, |site| site.make_dir(&path("/Photos/new"), 0o755).unwrap_err()).await;

    assert_eq!(
        said(&refused),
        (io::ErrorKind::StorageFull, "the device is out of space".to_owned())
    );
    assert_eq!(names_in(&rig.shared), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_upload_is_stopped_when_the_device_loses_the_folder_even_if_it_sends_nothing() {
    let rig = Rig::new().await;
    rig.share_writable();
    let site = rig.fs();
    // The device has made the file and says nothing more.
    let writer = with(&site, |site| {
        site.create_new(&path("/Photos/quiet.bin"), 0o600).unwrap()
    })
    .await;
    assert_eq!(names_in(&rig.shared), ["quiet.bin"]);

    rig.set_writable(false);

    // Well before the half minute the device may stay quiet for.
    gone(&rig.shared.join("quiet.bin")).await;
    drop(writer);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_revocation_is_seen_by_a_device_that_has_all_its_places_for_blocking_work_taken() {
    let rig = Rig::new().await;
    rig.share_writable();
    let site = rig.fs();
    let mut writer = with(&site, |site| site.create_new(&path("/Photos/held.bin"), 0o600).unwrap()).await;

    // The upload holds one place; the others are taken by calls that do not return.
    let node = rig.viewer.id();
    let places: Vec<_> = (1..MAX_BLOCKING_PER_DEVICE)
        .map(|_| rig.owner.link.ctx.blocking_ops.take(node).unwrap())
        .collect();
    assert!(rig.owner.link.ctx.blocking_ops.take(node).is_none());

    rig.set_writable(false);
    gone(&rig.shared.join("held.bin")).await;
    let error = on_thread(move || {
        writer.write(&[1u8; 10], &AtomicBool::new(false)).and_then(|()| {
            writer
                .finish(&end(0o600, None), &AtomicBool::new(false))
                .meta
                .map(|_| ())
        })
    })
    .await
    .unwrap_err();

    // Not told `busy`, which is what a device that has no place to spare is told: it is told what happened.
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    drop(places);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_is_stopped_by_a_revocation_when_all_the_places_of_the_device_are_taken() {
    let rig = Rig::new().await;
    let (mut reader, _) = begin_big_read(&rig).await;
    let node = rig.viewer.id();
    // The read holds one place.
    let places: Vec<_> = (1..MAX_BLOCKING_PER_DEVICE)
        .map(|_| rig.owner.link.ctx.blocking_ops.take(node).unwrap())
        .collect();

    rig.set_access(ShareAccess::Inbox);
    let error = on_thread(move || read_all(&mut *reader)).await.unwrap_err();

    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    drop(places);
}

#[tokio::test(flavor = "multi_thread")]
async fn unpairing_closes_the_connections_the_device_has_open() {
    let rig = Rig::new().await;
    let fs = rig.fs();
    assert!(super::files_tests::list(&fs, "/").await.is_ok());
    let node = rig.viewer.id();
    wait_until("the connection was not taken up", || {
        rig.owner.link.ctx.files_slots.held(&node) == 1
    })
    .await;

    rig.owner.link.unpair(&node).unwrap();

    // Not after the minute it may stay open when it is idle.
    wait_until("the connection of an unpaired device stays open", || {
        rig.owner.link.ctx.files_slots.held(&node) == 0
    })
    .await;
}

/// A removal that fails leaves the device paired: its connections stay open.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn an_unpairing_that_fails_to_remove_the_device_does_not_close_its_connections() {
    use std::os::unix::fs::PermissionsExt;

    let rig = Rig::new().await;
    let node = rig.viewer.id();
    let mut closed = rig.owner.link.ctx.unpaired.subscribe();
    let data = rig.owner.dir.path();

    // The device list cannot be written (a user that may write anyway, such as root, is not stopped by this).
    fs::set_permissions(data, fs::Permissions::from_mode(0o500)).unwrap();
    let stopped = fs::write(data.join("probe"), b"x").is_err();
    let result = rig.owner.link.unpair(&node);
    fs::set_permissions(data, fs::Permissions::from_mode(0o700)).unwrap();
    if !stopped {
        return;
    }

    assert!(result.is_err());
    assert!(rig.owner.link.ctx.is_paired(&node));
    assert!(closed.try_recv().is_err(), "no connection is told to close");

    // A removal that works tells them.
    rig.owner.link.unpair(&node).unwrap();
    assert_eq!(closed.try_recv().unwrap(), node);
}
