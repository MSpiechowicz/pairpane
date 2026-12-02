//! What a device may do after the sharing changes, after an unpairing and after a new pairing, and who is let in at all.

use std::fs;

use pairpane_core::model::{ShareAccess, SharingChange, SiteId};
use pairpane_core::vfs::RemoteFs;
use pretty_assertions::assert_eq;
use std::io;

use super::files_tests::{Rig, list, on_thread, path};
use super::tests::{Node, closed_with, loopback_config};
use crate::error::Error;
use crate::files::FILES_ALPN;
use crate::identity::KeyStores;
use crate::link::Link;

#[tokio::test(flavor = "multi_thread")]
async fn unpairing_ends_what_the_device_may_do() {
    let rig = Rig::new().await;
    rig.set_access(ShareAccess::Full);
    let fs = rig.fs();
    assert!(list(&fs, "/Home").await.is_ok());

    rig.owner.link.unpair(&rig.viewer.id()).unwrap();
    let on_the_old_connection = list(&fs, "/Home").await;
    let fresh = rig
        .viewer
        .link
        .device_site(rig.owner.id(), SiteId(8), "again".to_owned())
        .unwrap();
    let on_a_new_one = list(&fresh.fs(), "/").await;

    assert_eq!(
        on_the_old_connection.unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
    assert_eq!(on_a_new_one.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    assert!(matches!(
        rig.owner.link.sharing(&rig.viewer.id()),
        Err(Error::UnknownDevice)
    ));
    let file = fs::read_to_string(rig.owner.dir.path().join("link-sharing.json")).unwrap();
    assert!(!file.contains(&rig.viewer.id().to_string()), "{file}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_pairing_starts_from_the_inbox_only() {
    let rig = Rig::new().await;
    rig.share();
    rig.set_access(ShareAccess::Full);

    // Paired again without being unpaired first.
    rig.owner.pair_with(&rig.viewer).await;
    let sharing = rig.owner.link.sharing(&rig.viewer.id()).unwrap();

    assert_eq!((sharing.access, sharing.folders.len()), (ShareAccess::Inbox, 0));

    // And after an unpairing.
    rig.set_access(ShareAccess::Full);
    rig.owner.link.unpair(&rig.viewer.id()).unwrap();
    rig.owner.pair_with(&rig.viewer).await;

    assert_eq!(
        rig.owner.link.sharing(&rig.viewer.id()).unwrap().access,
        ShareAccess::Inbox
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_calls_of_sharing_refuse_a_device_that_is_not_paired() {
    let rig = Rig::new().await;
    let stranger = Node::start("stranger").await;

    let sharing = rig.owner.link.sharing(&stranger.id());
    let change = rig.owner.link.set_sharing(
        &stranger.id(),
        SharingChange::Access {
            access: ShareAccess::Full,
        },
    );
    let added = rig.owner.link.add_share(&stranger.id(), &rig.shared, false);
    let site = rig.owner.link.device_site(stranger.id(), SiteId(1), String::new());

    assert!(matches!(sharing, Err(Error::UnknownDevice)));
    assert!(matches!(change, Err(Error::UnknownDevice)));
    assert!(matches!(added, Err(Error::UnknownDevice)));
    assert!(matches!(site, Err(Error::UnknownDevice)));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_that_is_not_paired_is_closed_on_the_files_protocol() {
    let rig = Rig::new().await;
    let stranger = Node::start("stranger").await;
    let ctx = &stranger.link.ctx;

    let conn = ctx
        .endpoint
        .connect(ctx.dial(rig.owner.id(), &rig.owner.target().addrs), FILES_ALPN)
        .await
        .unwrap();

    assert_eq!(closed_with(&conn).await, crate::wire::CLOSE_NOT_ALLOWED);
}

/// The names of a listing, sorted.
async fn names_at(fs: &std::sync::Arc<dyn RemoteFs>, at: &str) -> Vec<String> {
    let mut names: Vec<String> = list(fs, at)
        .await
        .unwrap()
        .into_iter()
        .map(|entry| entry.name)
        .collect();
    names.sort();

    names
}

/// What a device that is shown `at` finds of the data folder: nothing may be listed, looked at or read.
async fn assert_nothing_of_the_data_folder(rig: &Rig, fs: &std::sync::Arc<dyn RemoteFs>, at: &str) {
    let data = rig.owner.dir.path();
    let name = data.file_name().unwrap().to_str().unwrap().to_owned();
    assert!(data.join("link-devices.json").exists());

    assert!(!names_at(fs, &parent_of(at)).await.contains(&name));

    let (folder, file) = (path(at), path(&format!("{at}/link-devices.json")));
    let site = std::sync::Arc::clone(fs);
    let found = on_thread(move || {
        (
            site.lstat(&folder),
            site.stat(&file),
            site.read_dir(&folder, &std::sync::atomic::AtomicBool::new(false)),
            site.open_read(&file).map(|_| ()),
            site.lstat(&file),
        )
    })
    .await;

    assert_eq!(found.0.unwrap(), None);
    assert_eq!(found.1.unwrap(), None);
    assert_eq!(found.2.unwrap_err().kind(), io::ErrorKind::NotFound);
    assert_eq!(found.3.unwrap_err().kind(), io::ErrorKind::NotFound);
    assert_eq!(found.4.unwrap(), None);
}

fn parent_of(at: &str) -> String {
    let (parent, _) = at.rsplit_once('/').unwrap();

    if parent.is_empty() {
        "/".to_owned()
    } else {
        parent.to_owned()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn full_access_never_shows_the_data_folder_of_the_service() {
    let rig = Rig::with_data_in_home().await;
    fs::write(rig.home.join("notes.txt"), b"hi").unwrap();
    rig.set_access(ShareAccess::Full);
    let fs = rig.fs();
    let name = rig.owner.dir.path().file_name().unwrap().to_str().unwrap().to_owned();

    assert_eq!(names_at(&fs, "/Home").await, ["notes.txt"]);
    assert_nothing_of_the_data_folder(&rig, &fs, &format!("/Home/{name}")).await;

    // The whole disk reaches it by another path, which is hidden too.
    #[cfg(unix)]
    {
        let home = rig.home.canonicalize().unwrap();
        let at = format!("/Computer{}/{name}", home.display());

        assert!(
            !names_at(&fs, &format!("/Computer{}", home.display()))
                .await
                .contains(&name)
        );
        assert_nothing_of_the_data_folder(&rig, &fs, &at).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shared_folder_that_holds_the_data_folder_shows_everything_else() {
    let rig = Rig::with_data_in_home().await;
    fs::write(rig.home.join("notes.txt"), b"hi").unwrap();
    let name = rig.owner.dir.path().file_name().unwrap().to_str().unwrap().to_owned();

    let shared = rig
        .owner
        .link
        .add_share(&rig.viewer.id(), &rig.home, false)
        .unwrap()
        .folders[0]
        .name
        .clone();
    rig.set_access(ShareAccess::Folders);
    let fs = rig.fs();

    assert_eq!(names_at(&fs, &format!("/{shared}")).await, ["notes.txt"]);
    assert_nothing_of_the_data_folder(&rig, &fs, &format!("/{shared}/{name}")).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_data_folder_and_the_folders_in_it_cannot_be_shared() {
    let rig = Rig::with_data_in_home().await;
    let data = rig.owner.dir.path();
    fs::create_dir(data.join("inside")).unwrap();

    for folder in [data.to_owned(), data.join("inside")] {
        let added = rig.owner.link.add_share(&rig.viewer.id(), &folder, false);

        assert!(matches!(added, Err(Error::InvalidShare)), "{folder:?}: {added:?}");
    }
    assert!(rig.owner.link.sharing(&rig.viewer.id()).unwrap().folders.is_empty());

    // The folder that holds it can be.
    rig.owner.link.add_share(&rig.viewer.id(), &rig.home, false).unwrap();
}

/// A share that already is in the sharing file but now leads to the data folder (a link was put in its place) is not granted.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_stored_share_that_leads_to_the_data_folder_is_not_granted() {
    let rig = Rig::with_data_in_home().await;
    let spare = rig.home.join("spare");
    fs::create_dir(&spare).unwrap();
    rig.owner.link.add_share(&rig.viewer.id(), &spare, false).unwrap();
    rig.share();
    rig.set_access(ShareAccess::Folders);
    let fs = rig.fs();
    assert_eq!(names_at(&fs, "/").await, ["Inbox", "Photos", "spare"]);

    fs::remove_dir(&spare).unwrap();
    std::os::unix::fs::symlink(rig.owner.dir.path(), &spare).unwrap();

    assert_eq!(names_at(&fs, "/").await, ["Inbox", "Photos"]);
    assert_eq!(list(&fs, "/spare").await.unwrap_err().kind(), io::ErrorKind::NotFound);
    assert_eq!(
        list(&fs, "/spare/link-devices.json").await.unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
}

/// The data folder is told by what it is each time: one that was moved away and replaced by a new one at the same path
/// is hidden, and so is the one that was moved.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_data_folder_that_is_made_again_is_hidden_too() {
    let rig = Rig::with_data_in_home().await;
    rig.set_access(ShareAccess::Full);
    let fs = rig.fs();
    let data = rig.owner.dir.path();
    let name = data.file_name().unwrap().to_str().unwrap().to_owned();
    assert!(!names_at(&fs, "/Home").await.contains(&name));

    let moved = rig.home.join("moved-away");
    fs::rename(data, &moved).unwrap();
    fs::create_dir(data).unwrap();
    fs::write(data.join("link-devices.json"), b"{}").unwrap();

    let names = names_at(&fs, "/Home").await;
    assert_eq!(names.len(), 0, "the data folder is shown: {names:?}");
    assert_nothing_of_the_data_folder_at(&fs, &format!("/Home/{name}")).await;
    assert_nothing_of_the_data_folder_at(&fs, "/Home/moved-away").await;
}

/// What a device finds of a folder that is hidden: it is not there.
#[cfg(unix)]
async fn assert_nothing_of_the_data_folder_at(fs: &std::sync::Arc<dyn RemoteFs>, at: &str) {
    let (folder, file) = (path(at), path(&format!("{at}/link-devices.json")));
    let site = std::sync::Arc::clone(fs);
    let found = on_thread(move || (site.lstat(&folder), site.open_read(&file).map(|_| ()))).await;

    assert_eq!(found.0.unwrap(), None, "{at}");
    assert_eq!(found.1.unwrap_err().kind(), io::ErrorKind::NotFound, "{at}");
}

/// A sharing file of a newer version cannot be forgotten from, so a device that is paired meanwhile could get back what
/// an earlier pairing of it shared: no pairing is made while it stands, and an unpairing still is.
#[tokio::test(flavor = "multi_thread")]
async fn pairing_is_paused_while_the_sharing_file_is_of_a_newer_version() {
    let dir = tempfile::TempDir::new().unwrap();
    let store = std::sync::Arc::new(crate::identity::MemoryStore::new());
    let viewer = Node::start("viewer").await;
    let first = Link::start(loopback_config(dir.path()), KeyStores::single(store.clone()))
        .await
        .unwrap();
    let offer = first.begin_pairing().unwrap();
    viewer
        .link
        .join(&offer.code, &first.this_device().unwrap().target())
        .await
        .unwrap();
    first.shutdown().await;
    fs::write(dir.path().join("link-sharing.json"), r#"{"version":3,"future":true}"#).unwrap();

    let owner = Link::start(loopback_config(dir.path()), KeyStores::single(store))
        .await
        .unwrap();
    let (offer, joined) = (owner.begin_pairing(), owner.join("0000-0000", &viewer.target()).await);
    let paired = owner.devices().unwrap();

    assert!(matches!(offer, Err(Error::SharingLocked)), "{offer:?}");
    assert!(matches!(joined, Err(Error::SharingLocked)), "{joined:?}");
    assert_eq!(paired.len(), 1);

    // The device that was paired can still be unpaired, and the file is as it was.
    owner.unpair(&paired[0].node_id).unwrap();
    assert!(owner.devices().unwrap().is_empty());
    let file = fs::read_to_string(dir.path().join("link-sharing.json")).unwrap();
    assert_eq!(file, r#"{"version":3,"future":true}"#);
}

/// The pin step refuses too, for a pairing that was started before the file was seen to be newer or by another path.
#[tokio::test(flavor = "multi_thread")]
async fn a_device_is_not_pinned_while_the_sharing_file_is_of_a_newer_version() {
    let dir = tempfile::TempDir::new().unwrap();
    fs::write(dir.path().join("link-sharing.json"), r#"{"version":3}"#).unwrap();
    let owner = Node::start_in(dir, "owner", |_| {}).await;
    let viewer = Node::start("viewer").await;

    let pinned = owner.link.ctx.pin(viewer.id(), "viewer".to_owned(), Vec::new()).await;

    assert!(matches!(pinned, Err(Error::SharingLocked)), "{pinned:?}");
    assert!(owner.link.devices().unwrap().is_empty());
}
