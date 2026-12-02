//! What a device is not shown even when it may browse: an Inbox that is a link, and the system's own folders.

#[cfg(unix)]
use std::fs;

#[cfg(target_os = "linux")]
use pairpane_core::model::ShareAccess;

#[cfg(unix)]
use super::files_tests::{Rig, list, on_thread, path};

/// The Inbox is a folder nobody picked: a link in its place is not followed, so it is as if it were not there.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn an_inbox_that_is_a_link_is_empty_and_what_is_behind_it_is_not_read() {
    let rig = Rig::new().await;
    let behind = rig.area.path().join("behind");
    fs::create_dir(&behind).unwrap();
    fs::write(behind.join("secret.txt"), b"secret").unwrap();
    std::os::unix::fs::symlink(&behind, &rig.inbox).unwrap();
    let site = rig.fs();

    let listed = list(&site, "/Inbox").await.unwrap();
    let (looked, read) = {
        let site = std::sync::Arc::clone(&site);
        on_thread(move || {
            (
                site.lstat(&path("/Inbox/secret.txt")),
                site.open_read(&path("/Inbox/secret.txt")).map(|_| ()),
            )
        })
        .await
    };

    assert!(listed.is_empty());
    assert_eq!(looked.unwrap(), None);
    assert_eq!(read.unwrap_err().kind(), std::io::ErrorKind::NotFound);
}

/// With full access the whole disk is shown, except the views of the system and its devices.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn the_views_of_the_system_are_not_in_the_computer() {
    let rig = Rig::new().await;
    rig.set_access(ShareAccess::Full);
    let site = rig.fs();

    let names: Vec<String> = list(&site, "/Computer")
        .await
        .unwrap()
        .into_iter()
        .map(|entry| entry.name)
        .collect();
    let (looked, listed, read) = {
        let site = std::sync::Arc::clone(&site);
        on_thread(move || {
            (
                site.lstat(&path("/Computer/proc")),
                site.read_dir(&path("/Computer/sys"), &std::sync::atomic::AtomicBool::new(false)),
                site.open_read(&path("/Computer/proc/self/environ")).map(|_| ()),
            )
        })
        .await
    };

    assert!(
        names.contains(&"tmp".to_owned()) || names.contains(&"etc".to_owned()),
        "{names:?}"
    );
    for hidden in ["proc", "sys", "dev", "run"] {
        assert!(!names.contains(&hidden.to_owned()), "{hidden}");
    }
    assert_eq!(looked.unwrap(), None);
    assert_eq!(listed.unwrap_err().kind(), std::io::ErrorKind::NotFound);
    assert_eq!(read.unwrap_err().kind(), std::io::ErrorKind::NotFound);
    assert!(list(&site, "/Computer/dev").await.is_err());
}

/// What of the system a device must not see through the root of the disk, however the root was granted.
#[cfg(target_os = "linux")]
async fn assert_views_of_the_system_are_not_in(site: &std::sync::Arc<dyn pairpane_core::vfs::RemoteFs>, root: &str) {
    let names: Vec<String> = list(site, root)
        .await
        .unwrap()
        .into_iter()
        .map(|entry| entry.name)
        .collect();
    let (looked, listed, read) = {
        let (looking, listing, reading) = (
            std::sync::Arc::clone(site),
            std::sync::Arc::clone(site),
            std::sync::Arc::clone(site),
        );
        let (proc, sys, environ) = (
            path(&format!("{root}/proc")),
            path(&format!("{root}/sys")),
            path(&format!("{root}/proc/{}/environ", std::process::id())),
        );

        on_thread(move || {
            (
                looking.lstat(&proc),
                listing.read_dir(&sys, &std::sync::atomic::AtomicBool::new(false)),
                reading.open_read(&environ).map(|_| ()),
            )
        })
        .await
    };

    assert!(
        names.contains(&"tmp".to_owned()) || names.contains(&"etc".to_owned()),
        "{names:?}"
    );
    for hidden in ["proc", "sys", "dev"] {
        assert!(!names.contains(&hidden.to_owned()), "{root}: {hidden}");
    }
    assert_eq!(looked.unwrap(), None, "{root}");
    assert_eq!(listed.unwrap_err().kind(), std::io::ErrorKind::NotFound, "{root}");
    assert_eq!(read.unwrap_err().kind(), std::io::ErrorKind::NotFound, "{root}");
}

/// A folder that is the root of the disk, picked as a shared folder, is the disk but not the views of the system.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn a_shared_folder_that_is_the_root_of_the_disk_does_not_show_the_views_of_the_system() {
    let rig = Rig::new().await;
    rig.owner
        .link
        .add_share(&rig.viewer.id(), std::path::Path::new("/"), false)
        .unwrap();
    rig.set_access(ShareAccess::Folders);

    assert_views_of_the_system_are_not_in(&rig.fs(), "/Folder").await;
}

/// The same for a home folder that is the root of the disk.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn a_home_folder_that_is_the_root_of_the_disk_does_not_show_the_views_of_the_system() {
    let rig = Rig::with_home_at_root().await;
    rig.set_access(ShareAccess::Full);

    assert_views_of_the_system_are_not_in(&rig.fs(), "/Home").await;
}

/// `/run` is left out of `Computer` only: a folder shared from below it is shown as it was chosen.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_shared_from_below_run_is_shown() {
    let Ok(below) = tempfile::TempDir::new_in("/run") else {
        // This machine does not let a test make a folder there.
        return;
    };
    fs::write(below.path().join("here.txt"), b"hi").unwrap();
    let rig = Rig::new().await;
    rig.owner.link.add_share(&rig.viewer.id(), below.path(), false).unwrap();
    rig.set_access(ShareAccess::Folders);
    let name = rig.owner.link.sharing(&rig.viewer.id()).unwrap().folders[0]
        .name
        .clone();

    let listed = list(&rig.fs(), &format!("/{name}")).await.unwrap();

    assert_eq!(listed.len(), 1);
}
