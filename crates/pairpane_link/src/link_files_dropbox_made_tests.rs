//! Where a drop box takes new things (at the top of the Inbox, and in folders the device made), and what it does to the files it
//! takes: the execute bits are left off, and a file from another computer is marked as one.

use std::fs;
use std::path::Path;
use std::sync::Arc;

use pairpane_core::model::ShareAccess;
use pairpane_core::vfs::RemoteFs;
use pretty_assertions::assert_eq;

use super::files_dropbox_tests::drop_box;
use super::files_tests::{Rig, path};
use super::files_upload_tests::names_in;
use super::files_write_tests::{end, upload, with};
use super::tests::Node;

/// Tries to make a folder and a file at `parent` (the folder `on_disk`, which holds `before`), which the drop box must
/// refuse, and checks nothing was made.
async fn assert_nothing_made_in(site: &Arc<dyn RemoteFs>, parent: &str, (on_disk, before): (&Path, &[&str])) {
    let (folder, file) = {
        let (a, b) = (format!("{parent}/new"), format!("{parent}/new.txt"));

        with(site, move |site| {
            (
                site.make_dir(&path(&a), 0o755).unwrap_err(),
                site.create_new(&path(&b), 0o600).err().unwrap(),
            )
        })
        .await
    };

    drop_box(&folder);
    drop_box(&file);
    assert_eq!(names_in(on_disk), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_drop_box_takes_nothing_new_in_a_folder_it_did_not_make() {
    let rig = Rig::new().await;
    let foreign = rig.inbox.join("kept-by-the-user");
    fs::create_dir_all(foreign.join("deeper")).unwrap();
    let site = rig.fs();

    assert_nothing_made_in(&site, "/Inbox/kept-by-the-user", (&foreign, &["deeper"])).await;
    assert_nothing_made_in(&site, "/Inbox/kept-by-the-user/deeper", (&foreign.join("deeper"), &[])).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_drop_box_takes_new_things_at_the_top_and_in_the_folders_the_device_made() {
    let rig = Rig::new().await;
    fs::create_dir_all(rig.inbox.join("olddir")).unwrap();
    let site = rig.fs();

    with(&site, |site| {
        site.make_dir(&path("/Inbox/mine"), 0o755).unwrap();
        site.make_dir(&path("/Inbox/mine/inner"), 0o755).unwrap();
        upload(site, "/Inbox/mine/inner/f.txt", b"hi", end(0o600, None))
            .unwrap()
            .meta
            .unwrap();
        upload(site, "/Inbox/top.txt", b"top", end(0o600, None))
            .unwrap()
            .meta
            .unwrap();
    })
    .await;

    assert_eq!(fs::read(rig.inbox.join("mine/inner/f.txt")).unwrap(), b"hi");
    assert_eq!(names_in(&rig.inbox), ["mine", "olddir", "top.txt"]);
}

/// What one device made is not a place for another: a folder is its maker's, kept across the maker's connections.
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_another_device_made_is_not_a_place_to_make_things() {
    let rig = Rig::new().await;
    let other = Node::start("other").await;
    rig.owner.pair_with(&other).await;
    let theirs = other
        .link
        .device_site(rig.owner.id(), pairpane_core::model::SiteId(3), "the owner".to_owned())
        .unwrap()
        .fs();
    let site = rig.fs();
    with(&site, |site| site.make_dir(&path("/Inbox/mine"), 0o755).unwrap()).await;

    assert_nothing_made_in(&theirs, "/Inbox/mine", (&rig.inbox.join("mine"), &[])).await;
    // Its own is there to make things in, also on a new connection.
    with(&rig.fs(), |site| {
        site.make_dir(&path("/Inbox/mine/more"), 0o755).unwrap()
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shared_folder_and_the_home_folder_take_new_things_in_folders_that_were_there() {
    let rig = Rig::new().await;
    rig.share_writable();
    fs::create_dir_all(rig.shared.join("old/deeper")).unwrap();
    let site = rig.fs();

    with(&site, |site| {
        site.make_dir(&path("/Photos/old/deeper/new"), 0o755).unwrap();
        upload(site, "/Photos/old/f.txt", b"x", end(0o600, None))
            .unwrap()
            .meta
            .unwrap();
    })
    .await;
    rig.set_access(ShareAccess::Full);
    fs::create_dir_all(rig.home.join("old")).unwrap();
    with(&site, |site| site.make_dir(&path("/Home/old/new"), 0o755).unwrap()).await;

    assert!(rig.shared.join("old/deeper/new").is_dir());
    assert!(rig.home.join("old/new").is_dir());
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_drop_box_leaves_the_execute_bits_off_what_it_takes_and_a_full_folder_keeps_them() {
    use super::files_write_tests::mode_of;

    let rig = Rig::new().await;
    rig.share_writable();
    let site = rig.fs();

    with(&site, |site| {
        for at in ["/Inbox/run.sh", "/Photos/run.sh"] {
            upload(site, at, b"a script\n", end(0o755, None)).unwrap().meta.unwrap();
        }
        upload(site, "/Inbox/private.txt", b"x", end(0o600, None))
            .unwrap()
            .meta
            .unwrap();
        upload(site, "/Inbox/all.txt", b"x", end(0o777, None))
            .unwrap()
            .meta
            .unwrap();
    })
    .await;

    assert_eq!(mode_of(&rig.inbox.join("run.sh")), 0o644);
    assert_eq!(mode_of(&rig.inbox.join("private.txt")), 0o600);
    // Nor can the group or the others write to what a drop box takes.
    assert_eq!(mode_of(&rig.inbox.join("all.txt")), 0o644);
    assert_eq!(mode_of(&rig.shared.join("run.sh")), 0o755);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_drop_box_keeps_the_write_of_the_group_and_the_others_off_the_folders_it_makes_and_a_full_folder_does_not() {
    use super::files_write_tests::mode_of;

    let rig = Rig::new().await;
    rig.share_writable();
    let site = rig.fs();

    with(&site, |site| {
        site.make_dir(&path("/Inbox/open"), 0o777).unwrap();
        site.make_dir(&path("/Inbox/later"), 0o700).unwrap();
        site.set_folder_meta(&path("/Inbox/later"), 0o777, None).unwrap();
        site.make_dir(&path("/Inbox/private"), 0o700).unwrap();
        site.make_dir(&path("/Photos/later"), 0o700).unwrap();
        site.set_folder_meta(&path("/Photos/later"), 0o777, None).unwrap();
    })
    .await;

    // The mode of a new folder is also cut by the umask of this process, which only takes more away.
    assert_eq!(mode_of(&rig.inbox.join("open")) & 0o022, 0);
    assert_eq!(mode_of(&rig.inbox.join("later")), 0o755);
    assert_eq!(mode_of(&rig.inbox.join("private")), 0o700);
    assert_eq!(mode_of(&rig.shared.join("later")), 0o777);
}

/// A file that came from another computer is marked as one (nothing on Linux, where no system keeps such a marker).
#[cfg(any(target_os = "macos", windows))]
#[tokio::test(flavor = "multi_thread")]
async fn a_received_file_is_marked_as_downloaded() {
    let rig = Rig::new().await;
    let site = rig.fs();

    with(&site, |site| {
        upload(site, "/Inbox/got.txt", b"x", end(0o600, None))
            .unwrap()
            .meta
            .unwrap();
    })
    .await;

    #[cfg(target_os = "macos")]
    {
        let mut value = [0u8; 256];
        let len = rustix::fs::getxattr(rig.inbox.join("got.txt"), "com.apple.quarantine", &mut value).unwrap();
        assert!(len > 0);
    }
    #[cfg(windows)]
    {
        let mark = fs::read_to_string(rig.inbox.join("got.txt:Zone.Identifier")).unwrap();
        assert!(mark.contains("ZoneId=3"), "{mark}");
    }
}
