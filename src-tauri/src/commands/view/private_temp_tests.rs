//! Tests of the private temporary folder: it is private and goes away with its file, the sweep removes the stale ones and
//! nothing else, and a copy leaves the reserve.

use std::fs;
use std::path::PathBuf;

use pairpane_core::archive::MIN_FREE_RESERVE;

use super::private_temp::{PREFIX, Scratch, has_room, private_folder, sweep_in};

/// The temporary folders of the viewer that hold a file called `name`.
pub(super) fn folders_holding(name: &str) -> Vec<PathBuf> {
    let listing = fs::read_dir(std::env::temp_dir()).expect("temp folder");

    listing
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(PREFIX))
        .map(|entry| entry.path())
        .filter(|folder| folder.join(name).exists())
        .collect()
}

#[test]
fn the_scratch_folder_is_private_and_goes_away_with_its_file() {
    let scratch = Scratch::create("note.txt").expect("created");
    let folder = scratch.folder.clone();
    drop(scratch.open_file().expect("file"));

    assert!(folder.starts_with(std::env::temp_dir()));
    assert!(folder.file_name().expect("name").to_string_lossy().starts_with(PREFIX));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let mode = |path: &std::path::Path| fs::metadata(path).expect("exists").permissions().mode() & 0o777;
        assert_eq!(mode(&folder), 0o700);
        assert_eq!(mode(&folder.join("note.txt")), 0o600);
    }
    assert!(
        scratch.open_file().is_err(),
        "the file is created new, never opened over another"
    );

    drop(scratch);

    assert!(!folder.exists());
}

#[test]
fn the_sweep_removes_stale_folders_of_the_viewer_and_nothing_else() {
    let temp = tempfile::tempdir().expect("a temporary folder of its own");
    let stale = temp.path().join(format!("{PREFIX}stale"));
    private_folder(&stale).expect("stale folder");
    fs::write(stale.join("left.txt"), "left behind").expect("file");
    let other = temp.path().join("pairpane-keep-me");
    fs::create_dir(&other).expect("another folder");

    sweep_in(temp.path());

    assert!(!stale.exists(), "the stale folder is gone");
    assert!(other.exists(), "other folders stay");
}

#[cfg(unix)]
#[test]
fn the_sweep_never_follows_a_link_named_like_a_viewer_folder() {
    let temp = tempfile::tempdir().expect("a temporary folder of its own");
    let target = tempfile::tempdir().expect("target");
    fs::write(target.path().join("keep.txt"), "x").expect("file");
    let link = temp.path().join(format!("{PREFIX}link"));
    std::os::unix::fs::symlink(target.path(), &link).expect("link");

    sweep_in(temp.path());

    assert!(
        target.path().join("keep.txt").exists(),
        "what the link leads to is untouched"
    );
}

#[test]
fn an_entry_is_viewed_only_where_it_leaves_the_reserve_on_the_temporary_volume() {
    let reserve = MIN_FREE_RESERVE;

    assert!(has_room(None, u64::MAX));
    assert!(has_room(Some(reserve + 10), 10));
    assert!(!has_room(Some(reserve + 9), 10));
    assert!(!has_room(Some(reserve), 1));
}
