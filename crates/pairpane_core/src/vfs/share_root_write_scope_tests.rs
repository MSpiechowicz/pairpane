//! Where a device may make new things (the folder they are made in is asked about), what identifies what it made, the
//! mark of a file that came from another computer, and the disk a new folder is on.

use std::fs;
use std::io::{self, ErrorKind};
use std::os::unix::fs::{MetadataExt, PermissionsExt};

use pretty_assertions::assert_eq;

use crate::vfs::share_root::{ItemId, ShareRoot, is_refused};
use crate::vfs::share_root_tests::share;

fn is_refusal<T>(result: io::Result<T>) -> bool {
    result.is_err_and(|error| is_refused(&error))
}

#[test]
fn a_new_file_or_folder_is_made_below_the_top_only_in_a_folder_the_caller_allows() {
    let root = tempfile::tempdir().expect("a folder");
    fs::create_dir_all(root.path().join("foreign/deeper")).expect("folders");
    let share = share(&root);
    let mine = share.make_dir(&["mine"], 0o755, None).expect("made at the top");
    let only_mine = |id: &ItemId| *id == mine;
    let never = |_: &ItemId| -> bool { panic!("the root itself is not asked about") };

    // The top of the root is not asked about.
    share
        .make_dir(&["top"], 0o755, Some(&never))
        .expect("a folder at the top");
    share
        .create_file(&["top.txt"], Some(&never))
        .expect("a file at the top");

    // A folder that is not the caller's: nothing is made, and the refusal is the caller's.
    assert!(is_refusal(share.make_dir(&["foreign", "x"], 0o755, Some(&only_mine))));
    assert!(is_refusal(share.create_file(&["foreign", "x.txt"], Some(&only_mine))));
    assert!(is_refusal(share.make_dir(
        &["foreign", "deeper", "x"],
        0o755,
        Some(&only_mine)
    )));
    assert!(!root.path().join("foreign/x").exists());
    assert!(!root.path().join("foreign/x.txt").exists());
    assert!(!root.path().join("foreign/deeper/x").exists());

    // The caller's own folder takes new things, and so does what is made in it.
    share
        .make_dir(&["mine", "inner"], 0o755, Some(&only_mine))
        .expect("in my folder");
    let file = share
        .create_file(&["mine", "f.txt"], Some(&only_mine))
        .expect("in my folder");
    file.finish(0o600, None, false).expect("kept");
    assert!(root.path().join("mine/inner").is_dir());
    assert!(root.path().join("mine/f.txt").is_file());

    // What the system refuses is not told as the caller's refusal.
    let missing = share
        .make_dir(&["nowhere", "x"], 0o755, Some(&only_mine))
        .expect_err("no folder");
    assert_eq!(missing.kind(), ErrorKind::NotFound);
    assert!(!is_refused(&missing));
}

/// The three ways an item is read must agree: from the handle of a file just made, from the name of a folder just made,
/// and from the entry as it is looked at to remove or rename it (and as the folder it is, to make something in it).
#[test]
fn an_item_has_one_id_however_it_is_read() {
    let root = tempfile::tempdir().expect("a folder");
    let share = share(&root);

    let file = share.create_file(&["f"], None).expect("a new file");
    let file_id = file.id().clone();
    file.finish(0o600, None, false).expect("kept");
    let folder_id = share.make_dir(&["d"], 0o755, None).expect("a folder");
    let closed_id = share
        .make_dir(&["closed"], 0o000, None)
        .expect("a folder nobody may enter");

    assert_eq!(
        share.remove_file(&["f"], &|id| *id == file_id).expect("the same file"),
        file_id
    );
    assert_eq!(
        share
            .remove_dir(&["closed"], &|id| *id == closed_id)
            .expect("the same folder"),
        closed_id
    );
    // The folder as it is walked to is the one that was made, so it takes what its maker allows.
    share
        .create_file(&["d", "x"], Some(&|id| *id == folder_id))
        .expect("walked to as the same folder")
        .finish(0o600, None, false)
        .expect("kept");
    assert_eq!(
        share
            .remove_dir(&["d"], &|id| *id == folder_id)
            .expect_err("not empty")
            .kind(),
        ErrorKind::DirectoryNotEmpty
    );
    assert_ne!(file_id, folder_id);
}

/// A file that is deleted and one made after it that is given its inode are two items where the filesystem keeps birth times.
#[test]
fn a_new_file_in_the_place_of_a_deleted_one_is_not_the_one_that_was_made() {
    let root = tempfile::tempdir().expect("a folder");
    let share = share(&root);
    let first = share.create_file(&["a"], None).expect("a new file");
    let first_id = first.id().clone();
    first.finish(0o600, None, false).expect("kept");
    let first_inode = fs::metadata(root.path().join("a")).expect("file").ino();
    let keeps_birth_times = fs::metadata(root.path().join("a")).expect("file").created().is_ok();
    fs::remove_file(root.path().join("a")).expect("deleted by the user");

    // Let the clock tick, then make files until one is given the inode that was freed (the filesystem may never do it).
    let mut again = None;
    for round in 0..50 {
        std::thread::sleep(std::time::Duration::from_millis(15));
        let name = format!("b{round}");
        let file = share.create_file(&[name.as_str()], None).expect("a new file");
        let id = file.id().clone();
        file.finish(0o600, None, false).expect("kept");
        if fs::metadata(root.path().join(&name)).expect("file").ino() == first_inode {
            again = Some((name, id));
            break;
        }
    }

    // A filesystem that gives the inode again and has no birth time cannot tell them apart (the documented residual).
    if let Some((name, id)) = again.filter(|_| keeps_birth_times) {
        assert_ne!(id, first_id);
        assert!(is_refusal(share.remove_file(&[name.as_str()], &|id| *id == first_id)));
        assert!(root.path().join(&name).exists());
    }
}

#[test]
fn a_file_is_marked_as_downloaded_and_is_kept_with_its_content() {
    let root = tempfile::tempdir().expect("a folder");
    let share = share(&root);
    let mut file = share.create_file(&["got.bin"], None).expect("a new file");

    file.write_all(b"bytes").expect("written");
    file.mark_downloaded();
    file.finish(0o640, None, false).expect("kept");

    assert_eq!(fs::read(root.path().join("got.bin")).expect("file"), b"bytes");
    assert_eq!(
        fs::metadata(root.path().join("got.bin"))
            .expect("file")
            .permissions()
            .mode()
            & 0o777,
        0o640
    );
    #[cfg(target_os = "macos")]
    {
        // The marker of a file from the network, put through the file's handle.
        let mut value = [0u8; 256];
        let len =
            rustix::fs::getxattr(root.path().join("got.bin"), "com.apple.quarantine", &mut value).expect("the marker");
        assert!(len > 0);
    }
}

/// A folder below the root that is on another disk is measured where it is, not by the disk of the root.
#[test]
fn the_space_of_a_new_folder_is_that_of_the_folder_it_is_made_in() {
    let device_of = |path: &str| fs::metadata(path).map(|meta| meta.dev());
    let Some(other) = ["/dev/shm", "/run/lock", "/run/user"]
        .into_iter()
        .find(|path| device_of(path).is_ok() && device_of(path).ok() != device_of("/").ok())
    else {
        // No second disk to look at here.
        return;
    };
    let share = ShareRoot::open(std::path::Path::new("/")).expect("the root of the disk");
    let names: Vec<&str> = other.trim_start_matches('/').split('/').collect();
    let mut entry = names.clone();
    entry.push("new");

    let there = share.free_space_at(&entry).expect("the space of that folder");
    let root = share.free_space().expect("the space of the root");
    let statvfs = rustix::fs::statvfs(other).expect("statvfs");

    assert_eq!(there.1, statvfs.f_blocks * statvfs.f_frsize);
    assert_ne!(there.1, root.1);
    assert_eq!(
        share
            .free_space_at(&["nowhere-at-all", "x"])
            .expect_err("no folder")
            .kind(),
        ErrorKind::NotFound
    );
}

/// A folder whose id could not be read right after it was made is not left behind: the caller is told it failed.
#[cfg(target_os = "linux")]
#[test]
fn a_new_folder_whose_id_cannot_be_read_is_not_left_behind() {
    use crate::ops::below_write::FAIL_NEW_FOLDER_ID;

    let root = tempfile::tempdir().expect("a folder");
    let share = share(&root);

    FAIL_NEW_FOLDER_ID.with(|fail| fail.set(true));
    share.make_dir(&["orphan"], 0o755, None).expect_err("told to fail");

    assert!(!root.path().join("orphan").exists());
    share
        .make_dir(&["orphan"], 0o755, None)
        .expect("the name is free again");
}

/// Giving an item an earlier modification time can change what the system tells it by (macOS moves its birth time
/// back), so the id given back is read once the time is set: it is what the item is when it is looked at afresh.
#[test]
fn the_id_given_after_an_earlier_time_is_set_is_the_one_the_item_has_when_looked_at_afresh() {
    let root = tempfile::tempdir().expect("a folder");
    let share = share(&root);
    let always = |_: &ItemId| true;

    let made = share.make_dir(&["folder"], 0o755, None).expect("a folder");
    let (before, after) = share
        .set_folder_meta(&["folder"], 0o700, Some(1_500_000_000), &always)
        .expect("meta");
    let (afresh, _) = share.rename(&["folder"], "renamed", &always).expect("renamed");

    assert_eq!(before, made);
    assert_eq!(after, afresh);

    let mut file = share.create_file(&["file"], None).expect("a file");
    file.write_all(b"bytes").expect("written");
    let written = file.finish(0o600, Some(1_500_000_000), false).expect("finished");
    let removed = share.remove_file(&["file"], &always).expect("removed");

    assert_eq!(written.id, removed);
}

/// A folder swapped in at the name after the caller was asked about the one that was there is refused with nothing set
/// on it, and the ownership of what the caller records is not handed on to it.
#[test]
fn a_folder_swapped_in_after_the_caller_was_asked_is_refused_and_left_as_it_is() {
    use crate::ops::below_write::BEFORE_OPEN_FOLDER;

    let root = tempfile::tempdir().expect("a folder");
    let share = share(&root);
    let always = |_: &ItemId| true;

    share.make_dir(&["d"], 0o755, None).expect("a folder");

    let path = root.path().to_path_buf();
    BEFORE_OPEN_FOLDER.with(|hook| {
        *hook.borrow_mut() = Some(Box::new(move || {
            fs::rename(path.join("d"), path.join("gone")).expect("moved away");
            fs::create_dir(path.join("d")).expect("another one");
            fs::set_permissions(path.join("d"), fs::Permissions::from_mode(0o755)).expect("mode");
        }));
    });

    let error = share
        .set_folder_meta(&["d"], 0o700, Some(1_000_000_000), &always)
        .expect_err("swapped");

    assert_eq!(error.kind(), ErrorKind::Other);
    assert!(!is_refused(&error));
    for name in ["d", "gone"] {
        let meta = fs::metadata(root.path().join(name)).expect("metadata");

        assert_eq!(meta.permissions().mode() & 0o777, 0o755);
        assert_ne!(meta.mtime(), 1_000_000_000);
    }
}
