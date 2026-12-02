//! What identifies an item a device made on Windows: the file behind a handle, never how its path is spelled. These run
//! on Windows only.

use std::fs;
use std::io;

use super::share_root::{ItemId, ShareRoot, is_refused};
use super::share_root_tests::share;

fn allow(_: &ItemId) -> bool {
    true
}

fn error_of<T>(result: io::Result<T>) -> io::Error {
    match result {
        Ok(_) => panic!("an error"),
        Err(error) => error,
    }
}

/// The share and the id of the file `mine.txt` that the device made there.
fn with_a_file_made() -> (tempfile::TempDir, ShareRoot, ItemId) {
    let root = tempfile::tempdir().expect("a folder");
    let share = share(&root);
    let made = share.create_file(&["mine.txt"], &allow).expect("a new file");
    let id = made.id().clone();
    made.finish(0o600, None, false).expect("kept");

    (root, share, id)
}

#[test]
fn a_name_that_folds_to_a_foreign_one_is_not_the_device_own() {
    let (root, share, mine) = with_a_file_made();
    fs::write(root.path().join("k.txt"), b"foreign").expect("file");
    let only_mine = |id: &ItemId| *id == mine;

    // The Kelvin sign may or may not be the same name as `k` for the disk; either way the foreign file stays.
    let result = share.remove_file(&["\u{212A}.txt"], &only_mine);

    assert!(result.is_err());
    assert_eq!(fs::read(root.path().join("k.txt")).expect("kept"), b"foreign");
    if let Err(error) = result {
        assert!(is_refused(&error) || error.kind() == io::ErrorKind::NotFound);
    }
}

#[test]
fn another_spelling_of_the_name_is_the_same_item() {
    let (_root, share, mine) = with_a_file_made();
    let only_mine = |id: &ItemId| *id == mine;

    share
        .remove_file(&["MINE.TXT"], &only_mine)
        .expect("the device's own file, by any case");
}

#[test]
fn an_owned_name_deleted_here_and_made_again_by_someone_else_is_not_owned() {
    let (root, share, mine) = with_a_file_made();
    fs::remove_file(root.path().join("mine.txt")).expect("removed here");
    fs::write(root.path().join("mine.txt"), b"theirs").expect("made again by someone else");
    let only_mine = |id: &ItemId| *id == mine;

    let error = error_of(share.remove_file(&["mine.txt"], &only_mine));

    assert!(is_refused(&error));
    assert_eq!(fs::read(root.path().join("mine.txt")).expect("kept"), b"theirs");
    share
        .remove_file(&["mine.txt"], &allow)
        .expect("anything goes when allowed");
}
