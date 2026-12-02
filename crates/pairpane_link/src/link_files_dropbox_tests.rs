//! The Inbox as a drop box: it is made when something is first written, it takes new files and folders from every device, and
//! a device may change only what it made itself, kept for the device and not for its connection. Where the Inbox is.

use std::fs;
use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};

use pairpane_core::model::{ShareAccess, SharingChange, SiteId};
use pairpane_core::vfs::RemoteFs;
use pretty_assertions::assert_eq;

use super::files_tests::{Rig, path};
use super::files_upload_tests::names_in;
use super::files_write_tests::{DROP_BOX, end, said, upload, with};
use super::tests::Node;

pub(super) fn drop_box(error: &io::Error) {
    assert_eq!(said(error), (io::ErrorKind::PermissionDenied, DROP_BOX.to_owned()));
}

/// Makes the file `at` of `site` out of `bytes`, which must be whole.
fn make_file(site: &dyn RemoteFs, at: &str, bytes: &[u8]) {
    upload(site, at, bytes, end(0o600, None)).unwrap().meta.unwrap();
}

/// Runs the change `op` on the site, which the drop box must refuse.
async fn shut_out<T: Send + 'static>(
    site: &Arc<dyn RemoteFs>,
    op: impl FnOnce(&dyn RemoteFs) -> io::Result<T> + Send + 'static,
) {
    let error = with(site, move |site| op(site).err().unwrap()).await;

    drop_box(&error);
}

/// Making a folder and a file where the Inbox belongs is refused as not allowed.
async fn assert_writes_refused(site: &Arc<dyn RemoteFs>) {
    let errors = with(site, |site| {
        vec![
            site.make_dir(&path("/Inbox/new"), 0o755).unwrap_err(),
            site.create_new(&path("/Inbox/new.txt"), 0o600).err().unwrap(),
        ]
    })
    .await;

    for error in &errors {
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    }
}

/// A second device paired with the owner of the rig, and its view of the owner's folders.
async fn paired_with_the_owner(rig: &Rig) -> (Node, Arc<dyn RemoteFs>) {
    let other = Node::start("other").await;
    rig.owner.pair_with(&other).await;
    let theirs = other
        .link
        .device_site(rig.owner.id(), SiteId(3), "the owner".to_owned())
        .unwrap()
        .fs();

    (other, theirs)
}

/// A rig whose Inbox has what the user put there: a file and a folder the device did not make.
fn with_old_things(rig: &Rig) {
    fs::create_dir_all(rig.inbox.join("olddir")).unwrap();
    fs::write(rig.inbox.join("old.txt"), b"old").unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_inbox_is_made_by_the_first_write_and_never_by_looking() {
    let rig = Rig::new().await;
    let site = rig.fs();

    let looked = with(&site, |site| {
        let never = std::sync::atomic::AtomicBool::new(false);

        (
            site.read_dir(&path("/Inbox"), &never).unwrap().len(),
            site.stat(&path("/Inbox")).unwrap().is_some(),
            site.realpath(&path("/Inbox")).unwrap(),
            site.remove_file(&path("/Inbox/x")).unwrap_err().kind(),
            site.rename(&path("/Inbox/x"), &path("/Inbox/y")).unwrap_err().kind(),
            site.set_folder_meta(&path("/Inbox/x"), 0o700, None).unwrap_err().kind(),
            site.remove_dir(&path("/Inbox/x")).unwrap_err().kind(),
        )
    })
    .await;
    assert_eq!(looked.0, 0);
    assert!(looked.1);
    assert_eq!(looked.2, path("/Inbox"));
    assert_eq!([looked.3, looked.4, looked.5, looked.6], [io::ErrorKind::NotFound; 4]);
    assert!(!rig.inbox.exists());

    with(&site, |site| {
        upload(site, "/Inbox/first.txt", b"hi", end(0o644, None))
            .unwrap()
            .meta
            .unwrap();
    })
    .await;

    assert_eq!(fs::read(rig.inbox.join("first.txt")).unwrap(), b"hi");
    #[cfg(unix)]
    assert_eq!(super::files_write_tests::mode_of(&rig.inbox), 0o700);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_inbox_is_made_one_level_deep_only() {
    let rig = Rig::new().await;
    let deeper = rig.area.path().join("gone");
    fs::create_dir_all(deeper.join("box")).unwrap();
    rig.owner.link.set_inbox(Some(&deeper.join("box"))).unwrap();
    fs::remove_dir_all(&deeper).unwrap();
    let site = rig.fs();

    let (folder, file) = with(&site, |site| {
        (
            site.make_dir(&path("/Inbox/new"), 0o755).unwrap_err().kind(),
            site.create_new(&path("/Inbox/new.txt"), 0o600).err().unwrap().kind(),
        )
    })
    .await;

    assert_eq!((folder, file), (io::ErrorKind::NotFound, io::ErrorKind::NotFound));
    assert!(!deeper.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_where_the_inbox_belongs_refuses_every_write() {
    let rig = Rig::new().await;
    fs::write(&rig.inbox, b"not a folder").unwrap();
    let site = rig.fs();

    assert_writes_refused(&site).await;
    assert_eq!(fs::read(&rig.inbox).unwrap(), b"not a folder");
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_link_where_the_inbox_belongs_is_not_followed_by_a_write() {
    let rig = Rig::new().await;
    let elsewhere = rig.area.path().join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &rig.inbox).unwrap();
    let site = rig.fs();

    assert_writes_refused(&site).await;
    assert_eq!(names_in(&elsewhere), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_drop_box_changes_only_what_the_device_made_itself() {
    let rig = Rig::new().await;
    with_old_things(&rig);
    let site = rig.fs();

    // What the user put there is not the device's, to remove, to rename or to give other permissions.
    let refused = with(&site, |site| {
        vec![
            site.remove_file(&path("/Inbox/old.txt")).unwrap_err(),
            site.rename(&path("/Inbox/old.txt"), &path("/Inbox/new.txt"))
                .unwrap_err(),
            site.remove_dir(&path("/Inbox/olddir")).unwrap_err(),
            site.rename(&path("/Inbox/olddir"), &path("/Inbox/newdir")).unwrap_err(),
            site.set_folder_meta(&path("/Inbox/olddir"), 0o777, Some(1))
                .unwrap_err(),
        ]
    })
    .await;
    for error in &refused {
        drop_box(error);
    }
    assert_eq!(names_in(&rig.inbox), ["old.txt", "olddir"]);
    assert_eq!(fs::read(rig.inbox.join("old.txt")).unwrap(), b"old");

    // What it made, it changes: the upload's own way (a temporary name, put in place), and a folder of its own with what is in it.
    // Nothing new is made in a folder it did not make.
    shut_out(&site, |site| site.make_dir(&path("/Inbox/olddir/mine"), 0o700)).await;
    shut_out(&site, |site| site.create_new(&path("/Inbox/olddir/probe"), 0o600)).await;
    with(&site, |site| {
        upload(site, "/Inbox/file.part", b"bytes", end(0o644, None))
            .unwrap()
            .meta
            .unwrap();
        site.rename(&path("/Inbox/file.part"), &path("/Inbox/file")).unwrap();
        site.make_dir(&path("/Inbox/mine"), 0o700).unwrap();
        site.set_folder_meta(&path("/Inbox/mine"), 0o755, Some(1_500_000_000))
            .unwrap();
        make_file(site, "/Inbox/mine/probe", b"");
        site.remove_file(&path("/Inbox/mine/probe")).unwrap();
        site.remove_dir(&path("/Inbox/mine")).unwrap();
    })
    .await;
    assert_eq!(names_in(&rig.inbox), ["file", "old.txt", "olddir"]);
    assert_eq!(names_in(&rig.inbox.join("olddir")), Vec::<String>::new());
    assert_eq!(rig.owner.link.ctx.made.count(&rig.viewer.id()), 1);

    // It cannot put something where something is.
    let taken = with(&site, |site| {
        [
            site.create_new(&path("/Inbox/old.txt"), 0o600).err().unwrap().kind(),
            site.make_dir(&path("/Inbox/olddir"), 0o755).unwrap_err().kind(),
            site.rename(&path("/Inbox/file"), &path("/Inbox/old.txt"))
                .unwrap_err()
                .kind(),
        ]
    })
    .await;
    assert_eq!(taken, [io::ErrorKind::AlreadyExists; 3]);
    assert_eq!(fs::read(rig.inbox.join("old.txt")).unwrap(), b"old");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_inbox_is_a_drop_box_under_every_access_level() {
    let rig = Rig::new().await;
    with_old_things(&rig);
    rig.share_writable();
    let site = rig.fs();

    for access in [ShareAccess::Inbox, ShareAccess::Folders, ShareAccess::Full] {
        rig.set_access(access);

        shut_out(&site, |site| site.remove_file(&path("/Inbox/old.txt"))).await;
        assert!(rig.inbox.join("old.txt").exists());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reconnected_device_still_owns_what_it_made() {
    let rig = Rig::new().await;
    let site = rig.fs();
    with(&site, |site| {
        make_file(site, "/Inbox/a.part", b"a");
        make_file(site, "/Inbox/b.part", b"b");
        site.make_dir(&path("/Inbox/dir"), 0o700).unwrap();
    })
    .await;

    // The connection ends and the next call makes another; and a site of its own is another connection altogether.
    rig.site.close_if_idle(Duration::ZERO);
    let again = rig
        .viewer
        .link
        .device_site(rig.owner.id(), SiteId(9), "again".to_owned())
        .unwrap()
        .fs();

    with(&site, |site| {
        site.rename(&path("/Inbox/a.part"), &path("/Inbox/a")).unwrap()
    })
    .await;
    with(&again, |site| {
        site.rename(&path("/Inbox/b.part"), &path("/Inbox/b")).unwrap();
        site.set_folder_meta(&path("/Inbox/dir"), 0o755, None).unwrap();
        site.remove_dir(&path("/Inbox/dir")).unwrap();
        site.remove_file(&path("/Inbox/b")).unwrap();
    })
    .await;

    assert_eq!(names_in(&rig.inbox), ["a"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn another_device_does_not_own_it() {
    let rig = Rig::new().await;
    let (_other, theirs) = paired_with_the_owner(&rig).await;
    let site = rig.fs();
    with(&site, |site| {
        make_file(site, "/Inbox/mine.part", b"m");
        site.make_dir(&path("/Inbox/mydir"), 0o700).unwrap();
    })
    .await;

    // It sees what is there, and takes nothing of it.
    let refused = with(&theirs, |site| {
        assert_eq!(site.stat(&path("/Inbox/mine.part")).unwrap().unwrap().size, 1);

        vec![
            site.remove_file(&path("/Inbox/mine.part")).unwrap_err(),
            site.rename(&path("/Inbox/mine.part"), &path("/Inbox/stolen"))
                .unwrap_err(),
            site.remove_dir(&path("/Inbox/mydir")).unwrap_err(),
            site.set_folder_meta(&path("/Inbox/mydir"), 0o777, None).unwrap_err(),
        ]
    })
    .await;
    for error in &refused {
        drop_box(error);
    }
    assert_eq!(names_in(&rig.inbox), ["mine.part", "mydir"]);

    // What it makes is its own, and the first is as shut out of it.
    with(&theirs, |site| site.make_dir(&path("/Inbox/theirdir"), 0o700).unwrap()).await;
    shut_out(&site, |site| site.remove_dir(&path("/Inbox/theirdir"))).await;
    with(&site, |site| {
        site.rename(&path("/Inbox/mine.part"), &path("/Inbox/mine")).unwrap()
    })
    .await;
    with(&theirs, |site| site.remove_dir(&path("/Inbox/theirdir")).unwrap()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_of_what_a_device_may_reach_forgets_what_that_device_made_and_no_other_does() {
    let rig = Rig::new().await;
    let (other, theirs) = paired_with_the_owner(&rig).await;
    let site = rig.fs();
    with(&site, |site| make_file(site, "/Inbox/a.part", b"a")).await;
    with(&theirs, |site| make_file(site, "/Inbox/b.part", b"b")).await;
    let made = &rig.owner.link.ctx.made;
    let (mine, others) = (rig.viewer.id(), other.id());
    assert_eq!((made.count(&mine), made.count(&others)), (1, 1));

    // A new pairing changes nothing of what the paired devices may reach.
    let third = Node::start("third").await;
    rig.owner.pair_with(&third).await;
    assert_eq!((made.count(&mine), made.count(&others)), (1, 1));

    // What another device may reach changed.
    let access = SharingChange::Access {
        access: ShareAccess::Folders,
    };
    rig.owner.link.set_sharing(&others, access).unwrap();
    assert_eq!((made.count(&mine), made.count(&others)), (1, 0));

    // What this one may reach changed.
    rig.set_access(ShareAccess::Folders);
    assert_eq!(made.count(&mine), 0);
    shut_out(&site, |site| site.rename(&path("/Inbox/a.part"), &path("/Inbox/a"))).await;
    assert_eq!(names_in(&rig.inbox), ["a.part", "b.part"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn unpairing_and_moving_the_inbox_forget_what_was_made() {
    let rig = Rig::new().await;
    let other = Node::start("other").await;
    rig.owner.pair_with(&other).await;
    let site = rig.fs();
    with(&site, |site| site.make_dir(&path("/Inbox/a"), 0o700).unwrap()).await;
    let made = &rig.owner.link.ctx.made;
    assert_eq!(made.count(&rig.viewer.id()), 1);

    let elsewhere = rig.area.path().join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    rig.owner.link.set_inbox(Some(&elsewhere)).unwrap();
    assert_eq!(made.count(&rig.viewer.id()), 0);

    rig.owner.link.set_inbox(None).unwrap();
    with(&site, |site| site.make_dir(&path("/Inbox/b"), 0o700).unwrap()).await;
    assert_eq!(made.count(&rig.viewer.id()), 1);

    // Another device that is unpaired takes nothing of it; its own unpairing does.
    rig.owner.link.unpair(&other.id()).unwrap();
    assert_eq!(made.count(&rig.viewer.id()), 1);

    rig.owner.link.unpair(&rig.viewer.id()).unwrap();
    assert_eq!(made.count(&rig.viewer.id()), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_that_made_no_request_for_an_hour_is_forgotten() {
    let rig = Rig::new().await;
    let site = rig.fs();
    with(&site, |site| site.make_dir(&path("/Inbox/a"), 0o700).unwrap()).await;
    let made = &rig.owner.link.ctx.made;
    let (node, now) = (rig.viewer.id(), Instant::now());

    made.touch_as_of(&node, now + Duration::from_secs(59 * 60));
    assert_eq!(made.count(&node), 1);

    // The time is counted from the last request, which was the one that has just been made.
    made.touch_as_of(&node, now + Duration::from_secs(59 * 60 + 30 * 60));
    assert_eq!(made.count(&node), 1);
    made.touch_as_of(&other_node(), now + Duration::from_secs(3 * 60 * 60));
    assert_eq!(made.count(&node), 0);
}

fn other_node() -> iroh::EndpointId {
    iroh::SecretKey::generate().public()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_that_owns_as_much_as_it_may_is_told_busy_until_something_goes() {
    let rig = Rig::new().await;
    rig.owner.link.ctx.made.set_cap(3);
    let site = rig.fs();

    let (busy, still_busy) = with(&site, |site| {
        site.make_dir(&path("/Inbox/a"), 0o700).unwrap();
        site.make_dir(&path("/Inbox/b"), 0o700).unwrap();
        make_file(site, "/Inbox/c", b"c");

        (
            site.make_dir(&path("/Inbox/d"), 0o700).unwrap_err(),
            site.create_new(&path("/Inbox/e"), 0o600).err().unwrap(),
        )
    })
    .await;

    assert_eq!(
        said(&busy),
        (io::ErrorKind::ResourceBusy, "the device is busy; try again".to_owned())
    );
    assert_eq!(still_busy.kind(), io::ErrorKind::ResourceBusy);
    assert_eq!(names_in(&rig.inbox), ["a", "b", "c"]);

    with(&site, |site| {
        site.remove_dir(&path("/Inbox/a")).unwrap();
        site.make_dir(&path("/Inbox/d"), 0o700).unwrap();
    })
    .await;
    assert_eq!(names_in(&rig.inbox), ["b", "c", "d"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shared_folder_that_is_writable_is_not_a_drop_box() {
    let rig = Rig::new().await;
    fs::write(rig.shared.join("theirs.txt"), b"t").unwrap();
    rig.share_writable();
    let site = rig.fs();

    with(&site, |site| {
        site.rename(&path("/Photos/theirs.txt"), &path("/Photos/renamed.txt"))
            .unwrap();
        site.remove_file(&path("/Photos/renamed.txt")).unwrap();
    })
    .await;

    assert_eq!(names_in(&rig.shared), Vec::<String>::new());
    assert_eq!(rig.owner.link.ctx.made.count(&rig.viewer.id()), 0);
}
