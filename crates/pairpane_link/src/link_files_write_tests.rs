//! Changing the folders of a paired device: new folders, renames, removals and the permissions of a folder, where the
//! device allows them, and the refusal where it does not.

use std::fs;
use std::io;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use pairpane_core::model::ShareAccess;
use pairpane_core::vfs::{Finished, RemoteFs, WriteEnd};
use pretty_assertions::assert_eq;

use super::files_tests::{Rig, list, on_thread, path};

/// Runs `work` with the site on a thread of its own, as a pane or a job would.
pub(super) async fn with<T: Send + 'static>(
    site: &Arc<dyn RemoteFs>,
    work: impl FnOnce(&dyn RemoteFs) -> T + Send + 'static,
) -> T {
    let site = Arc::clone(site);

    on_thread(move || work(&*site)).await
}

/// Makes the file `at` of `site` out of `bytes`, written in parts that fit no frame, and finishes it as `end` says.
pub(super) fn upload(site: &dyn RemoteFs, at: &str, bytes: &[u8], end: WriteEnd) -> io::Result<Finished> {
    let never = AtomicBool::new(false);
    let mut writer = site.create_new(&path(at), 0o600)?;

    for part in bytes.chunks(70_001) {
        writer.write(part, &never)?;
    }

    Ok(writer.finish(&end, &never))
}

pub(super) fn end(mode: u32, modified_s: Option<u32>) -> WriteEnd {
    WriteEnd {
        mode,
        modified_s,
        sync: false,
    }
}

/// The text of the error of a call, and its kind.
pub(super) fn said(error: &io::Error) -> (io::ErrorKind, String) {
    (error.kind(), error.to_string())
}

pub(super) const READ_ONLY: &str = "this folder of the device is read-only";
pub(super) const DROP_BOX: &str = "the device's Inbox only takes new files and folders";

#[cfg(unix)]
pub(super) fn mode_of(at: &std::path::Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;

    fs::metadata(at).unwrap().permissions().mode() & 0o777
}

#[tokio::test(flavor = "multi_thread")]
async fn a_writable_share_takes_a_new_folder_a_rename_and_the_removal_of_what_is_in_it() {
    let rig = Rig::new().await;
    rig.share_writable();
    let site = rig.fs();

    with(&site, |site| {
        site.make_dir(&path("/Photos/trip"), 0o750).unwrap();
        site.make_dir(&path("/Photos/trip/inner"), 0o700).unwrap();
        let written = upload(site, "/Photos/trip/a.txt", b"hello", end(0o640, Some(1_600_000_000))).unwrap();
        assert_eq!(written.meta.unwrap().size, 5);
        assert!(written.meta_set.is_ok());
        site.rename(&path("/Photos/trip/a.txt"), &path("/Photos/trip/b.txt"))
            .unwrap();
        site.set_folder_meta(&path("/Photos/trip"), 0o711, Some(1_500_000_000))
            .unwrap();
    })
    .await;

    let trip = rig.shared.join("trip");
    assert_eq!(fs::read(trip.join("b.txt")).unwrap(), b"hello");
    assert!(!trip.join("a.txt").exists());
    assert!(trip.join("inner").is_dir());
    #[cfg(unix)]
    {
        assert_eq!(mode_of(&trip), 0o711);
        assert_eq!(mode_of(&trip.join("b.txt")), 0o640);
        let time = fs::metadata(&trip).unwrap().modified().unwrap();
        assert_eq!(
            time,
            std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_500_000_000)
        );
    }

    with(&site, |site| {
        site.remove_file(&path("/Photos/trip/b.txt")).unwrap();
        site.remove_dir(&path("/Photos/trip/inner")).unwrap();
        site.remove_dir(&path("/Photos/trip")).unwrap();
    })
    .await;
    assert!(!trip.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_share_that_is_read_only_refuses_every_change_and_nothing_changes() {
    let rig = Rig::new().await;
    fs::write(rig.shared.join("a.txt"), b"keep").unwrap();
    fs::create_dir(rig.shared.join("dir")).unwrap();
    rig.share();
    let site = rig.fs();

    let errors = with(&site, |site| {
        vec![
            site.make_dir(&path("/Photos/new"), 0o755).unwrap_err(),
            site.remove_file(&path("/Photos/a.txt")).unwrap_err(),
            site.remove_dir(&path("/Photos/dir")).unwrap_err(),
            site.rename(&path("/Photos/a.txt"), &path("/Photos/b.txt")).unwrap_err(),
            site.set_folder_meta(&path("/Photos/dir"), 0o700, Some(5)).unwrap_err(),
            site.create_new(&path("/Photos/n.txt"), 0o600).err().unwrap(),
        ]
    })
    .await;

    for error in errors {
        assert_eq!(said(&error), (io::ErrorKind::PermissionDenied, READ_ONLY.to_owned()));
    }
    let mut names: Vec<_> = fs::read_dir(&rig.shared)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["a.txt", "dir"]);
    assert_eq!(fs::read(rig.shared.join("a.txt")).unwrap(), b"keep");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_share_that_stops_being_writable_refuses_the_next_change() {
    let rig = Rig::new().await;
    rig.share_writable();
    let site = rig.fs();
    with(&site, |site| site.make_dir(&path("/Photos/one"), 0o755).unwrap()).await;

    rig.set_writable(false);
    let refused = with(&site, |site| site.make_dir(&path("/Photos/two"), 0o755).unwrap_err()).await;
    rig.set_writable(true);
    with(&site, |site| site.make_dir(&path("/Photos/three"), 0o755).unwrap()).await;

    assert_eq!(said(&refused), (io::ErrorKind::PermissionDenied, READ_ONLY.to_owned()));
    assert!(rig.shared.join("one").is_dir() && rig.shared.join("three").is_dir());
    assert!(!rig.shared.join("two").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn full_access_changes_home_and_the_disk() {
    let rig = Rig::new().await;
    rig.set_access(ShareAccess::Full);
    fs::write(rig.home.join("old.txt"), b"old").unwrap();
    let site = rig.fs();

    with(&site, |site| {
        site.make_dir(&path("/Home/docs"), 0o755).unwrap();
        upload(site, "/Home/docs/a.txt", b"a", end(0o644, None))
            .unwrap()
            .meta
            .unwrap();
        site.rename(&path("/Home/old.txt"), &path("/Home/older.txt")).unwrap();
    })
    .await;

    assert_eq!(fs::read(rig.home.join("docs/a.txt")).unwrap(), b"a");
    assert_eq!(fs::read(rig.home.join("older.txt")).unwrap(), b"old");
    assert!(!rig.home.join("old.txt").exists());

    #[cfg(unix)]
    {
        // The disk is one root, "Computer", and the way to the folder is the real one.
        let real = rig.area.path().canonicalize().unwrap();
        let below = format!("/Computer/{}/home", real.strip_prefix("/").unwrap().to_str().unwrap());
        let (docs, file) = (format!("{below}/docs"), format!("{below}/docs/b.txt"));

        with(&site, move |site| {
            upload(site, &file, b"b", end(0o600, None)).unwrap().meta.unwrap();
            site.remove_file(&path(&file)).unwrap();
            site.remove_file(&path(&format!("{docs}/a.txt"))).unwrap();
        })
        .await;
        assert!(!rig.home.join("docs/a.txt").exists() && !rig.home.join("docs/b.txt").exists());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn full_access_that_is_taken_back_leaves_only_the_inbox_to_write_to() {
    let rig = Rig::new().await;
    rig.set_access(ShareAccess::Full);
    let site = rig.fs();
    with(&site, |site| site.make_dir(&path("/Home/one"), 0o755).unwrap()).await;

    rig.set_access(ShareAccess::Inbox);
    let after = with(&site, |site| site.make_dir(&path("/Home/two"), 0o755).unwrap_err()).await;

    assert_eq!(after.kind(), io::ErrorKind::NotFound);
    assert!(!rig.home.join("two").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rename_never_replaces_and_stays_in_its_folder() {
    let rig = Rig::new().await;
    fs::write(rig.shared.join("a.txt"), b"a").unwrap();
    fs::write(rig.shared.join("b.txt"), b"b").unwrap();
    fs::create_dir(rig.shared.join("sub")).unwrap();
    rig.share_writable();
    let site = rig.fs();

    let (taken, missing, other_folder, top) = with(&site, |site| {
        (
            site.rename(&path("/Photos/a.txt"), &path("/Photos/b.txt")).unwrap_err(),
            site.rename(&path("/Photos/none"), &path("/Photos/c.txt")).unwrap_err(),
            site.rename(&path("/Photos/a.txt"), &path("/Photos/sub/a.txt"))
                .unwrap_err(),
            site.rename(&path("/Photos"), &path("/Elsewhere")).unwrap_err(),
        )
    })
    .await;

    assert_eq!(
        said(&taken),
        (
            io::ErrorKind::AlreadyExists,
            "something with that name is already on the device".to_owned()
        )
    );
    assert_eq!(missing.kind(), io::ErrorKind::NotFound);
    // A device renames in a folder, and the site does not ask it for more.
    assert_eq!(other_folder.kind(), io::ErrorKind::InvalidInput);
    // The top of the device is not renamed, and not told as a name that is taken.
    assert_eq!(said(&top), (io::ErrorKind::PermissionDenied, READ_ONLY.to_owned()));
    assert_eq!(fs::read(rig.shared.join("a.txt")).unwrap(), b"a");
    assert_eq!(fs::read(rig.shared.join("b.txt")).unwrap(), b"b");
}

#[tokio::test(flavor = "multi_thread")]
async fn what_cannot_be_made_or_removed_is_told_by_kind() {
    let rig = Rig::new().await;
    fs::create_dir(rig.shared.join("full")).unwrap();
    fs::write(rig.shared.join("full/x"), b"x").unwrap();
    fs::write(rig.shared.join("a.txt"), b"a").unwrap();
    rig.share_writable();
    let site = rig.fs();

    let errors = with(&site, |site| {
        vec![
            site.make_dir(&path("/Photos/a.txt"), 0o755).unwrap_err(),
            site.make_dir(&path("/Photos/full"), 0o755).unwrap_err(),
            site.make_dir(&path("/Photos/none/deeper"), 0o755).unwrap_err(),
            site.remove_dir(&path("/Photos/full")).unwrap_err(),
            site.remove_dir(&path("/Photos/a.txt")).unwrap_err(),
            site.remove_file(&path("/Photos/full")).unwrap_err(),
            site.remove_file(&path("/Photos/none")).unwrap_err(),
            site.remove_file(&path("/Photos")).unwrap_err(),
            site.make_dir(&path("/Photos"), 0o755).unwrap_err(),
            site.create_new(&path("/Photos/a.txt"), 0o600).err().unwrap(),
            site.create_new(&path("/Photos/none/x"), 0o600).err().unwrap(),
            site.make_dir(&path("/Elsewhere/x"), 0o755).unwrap_err(),
        ]
    })
    .await;

    let kinds: Vec<_> = errors.iter().map(io::Error::kind).collect();
    assert_eq!(
        kinds,
        [
            io::ErrorKind::AlreadyExists,
            io::ErrorKind::AlreadyExists,
            io::ErrorKind::NotFound,
            io::ErrorKind::DirectoryNotEmpty,
            io::ErrorKind::NotADirectory,
            io::ErrorKind::InvalidInput,
            io::ErrorKind::NotFound,
            // The top of the device takes nothing and gives nothing: told as a refusal, not as a name that is taken.
            io::ErrorKind::PermissionDenied,
            io::ErrorKind::PermissionDenied,
            io::ErrorKind::AlreadyExists,
            io::ErrorKind::NotFound,
            io::ErrorKind::NotFound,
        ]
    );
    assert_eq!(errors[3].to_string(), "the folder on the device is not empty");
    assert!(rig.shared.join("full/x").exists());
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_link_is_removed_as_itself_and_never_followed_by_a_change() {
    let rig = Rig::new().await;
    let outside = rig.link_out();
    rig.share_writable();
    let site = rig.fs();

    let through = with(&site, |site| {
        vec![
            site.make_dir(&path("/Photos/out_link/new"), 0o755).unwrap_err(),
            upload(site, "/Photos/out_link/new.txt", b"x", end(0o600, None)).unwrap_err(),
            site.remove_file(&path("/Photos/out_link/secret.txt")).unwrap_err(),
            site.rename(&path("/Photos/out_link/secret.txt"), &path("/Photos/out_link/other"))
                .unwrap_err(),
            site.set_folder_meta(&path("/Photos/out_link"), 0o700, None)
                .unwrap_err(),
            site.remove_dir(&path("/Photos/out_link")).unwrap_err(),
        ]
    })
    .await;
    with(&site, |site| {
        site.remove_file(&path("/Photos/file_link")).unwrap();
        site.remove_file(&path("/Photos/out_link")).unwrap();
    })
    .await;

    for error in &through {
        assert!(
            matches!(error.kind(), io::ErrorKind::InvalidInput | io::ErrorKind::NotADirectory),
            "{error}"
        );
    }
    assert!(fs::read_dir(&outside).unwrap().count() == 1);
    assert_eq!(fs::read(outside.join("secret.txt")).unwrap(), b"secret");
    assert!(fs::symlink_metadata(rig.shared.join("file_link")).is_err());
    assert!(fs::symlink_metadata(rig.shared.join("out_link")).is_err());
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_gets_its_permissions_and_time_and_a_link_does_not() {
    use std::os::unix::fs::symlink;

    let rig = Rig::new().await;
    let outside = rig.outside();
    fs::create_dir(rig.shared.join("dir")).unwrap();
    fs::write(rig.shared.join("file"), b"f").unwrap();
    symlink(&outside, rig.shared.join("link")).unwrap();
    let before = mode_of(&outside);
    rig.share_writable();
    let site = rig.fs();

    let (done, link, file) = with(&site, |site| {
        (
            site.set_folder_meta(&path("/Photos/dir"), 0o750, Some(1_400_000_000)),
            site.set_folder_meta(&path("/Photos/link"), 0o777, Some(1)).unwrap_err(),
            site.set_folder_meta(&path("/Photos/file"), 0o777, None).unwrap_err(),
        )
    })
    .await;

    done.unwrap();
    assert_eq!(mode_of(&rig.shared.join("dir")), 0o750);
    assert_eq!(link.kind(), io::ErrorKind::InvalidInput);
    assert_eq!(file.kind(), io::ErrorKind::NotADirectory);
    assert_eq!(mode_of(&outside), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn realpath_tells_the_path_as_it_is_and_nothing_for_a_link_or_a_path_that_is_not_there() {
    let rig = Rig::new().await;
    fs::create_dir_all(rig.shared.join("a/b")).unwrap();
    fs::write(rig.shared.join("a/f.txt"), b"f").unwrap();
    rig.share();
    let site = rig.fs();

    let (top, root, inbox, deep, file, none, no_root) = with(&site, |site| {
        (
            site.realpath(&path("/")),
            site.realpath(&path("/Photos")),
            // The Inbox is not made, and is there for the device all the same.
            site.realpath(&path("/Inbox")),
            site.realpath(&path("/Photos/a/b")),
            site.realpath(&path("/Photos/a/f.txt")),
            site.realpath(&path("/Photos/none")).unwrap_err(),
            site.realpath(&path("/Nope")).unwrap_err(),
        )
    })
    .await;

    assert_eq!(top.unwrap(), path("/"));
    assert_eq!(root.unwrap(), path("/Photos"));
    assert_eq!(inbox.unwrap(), path("/Inbox"));
    assert_eq!(deep.unwrap(), path("/Photos/a/b"));
    assert_eq!(file.unwrap(), path("/Photos/a/f.txt"));
    assert_eq!(none.kind(), io::ErrorKind::NotFound);
    assert_eq!(no_root.kind(), io::ErrorKind::NotFound);
    assert!(!rig.inbox.exists());
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn realpath_refuses_a_path_with_a_link_on_it_or_at_its_end() {
    use std::os::unix::fs::symlink;

    let rig = Rig::new().await;
    let outside = rig.area.path().join("outside");
    fs::create_dir_all(outside.join("inner")).unwrap();
    symlink(&outside, rig.shared.join("link")).unwrap();
    rig.share();
    let site = rig.fs();

    let (at_end, on_the_way) = with(&site, |site| {
        (
            site.realpath(&path("/Photos/link")).unwrap_err(),
            site.realpath(&path("/Photos/link/inner")).unwrap_err(),
        )
    })
    .await;

    assert_eq!(at_end.kind(), io::ErrorKind::InvalidInput);
    assert_eq!(on_the_way.kind(), io::ErrorKind::InvalidInput);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_data_folder_of_the_owner_is_never_a_place_to_change() {
    let rig = Rig::with_data_in_home().await;
    rig.set_access(ShareAccess::Full);
    let data = rig
        .owner
        .dir
        .path()
        .strip_prefix(&rig.home)
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    let (folder, file) = (format!("/Home/{data}"), format!("/Home/{data}/link-sharing.json"));
    let devices = rig.owner.dir.path().join(crate::devices::DEVICES_FILE_NAME);
    let before = fs::read(&devices).unwrap();
    let site = rig.fs();

    let errors = with(&site, move |site| {
        vec![
            site.make_dir(&path(&format!("{folder}/new")), 0o755).unwrap_err(),
            upload(site, &format!("{folder}/new.txt"), b"x", end(0o600, None)).unwrap_err(),
            site.remove_file(&path(&file)).unwrap_err(),
            site.rename(&path(&file), &path(&format!("{folder}/other.json")))
                .unwrap_err(),
            site.set_folder_meta(&path(&folder), 0o777, None).unwrap_err(),
            site.remove_dir(&path(&folder)).unwrap_err(),
            site.realpath(&path(&folder)).unwrap_err(),
        ]
    })
    .await;

    for error in &errors {
        assert_eq!(error.kind(), io::ErrorKind::NotFound, "{error}");
    }
    assert!(!rig.owner.dir.path().join("new").exists() && !rig.owner.dir.path().join("new.txt").exists());
    assert_eq!(fs::read(&devices).unwrap(), before);
    assert!(
        list(&site, "/Home")
            .await
            .unwrap()
            .iter()
            .all(|entry| entry.name != data)
    );
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn the_views_of_the_system_are_never_a_place_to_change() {
    let rig = Rig::new().await;
    rig.set_access(ShareAccess::Full);
    let site = rig.fs();

    let errors = with(&site, |site| {
        vec![
            site.make_dir(&path("/Computer/proc/pairpane"), 0o755).unwrap_err(),
            site.make_dir(&path("/Computer/sys/pairpane"), 0o755).unwrap_err(),
            upload(site, "/Computer/proc/pairpane.txt", b"x", end(0o600, None)).unwrap_err(),
            site.remove_file(&path("/Computer/proc/self/environ")).unwrap_err(),
            site.rename(&path("/Computer/proc/self"), &path("/Computer/proc/me"))
                .unwrap_err(),
            site.realpath(&path("/Computer/proc/self")).unwrap_err(),
        ]
    })
    .await;

    for error in &errors {
        assert_eq!(error.kind(), io::ErrorKind::NotFound, "{error}");
    }
}
