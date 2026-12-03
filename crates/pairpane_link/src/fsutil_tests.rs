//! The copy of a file that cannot be read: how often, how much, through what, and with which rights.

use std::fs;
use std::path::Path;

use pretty_assertions::assert_eq;
use tempfile::TempDir;

use super::{MAX_COPIES, copy_aside};

const NAME: &str = "records.json";

fn copies(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut found: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("records.json.bad-"))
        .map(|entry| entry.path())
        .collect();
    found.sort();

    found
}

#[test]
fn a_file_is_copied_and_left_where_it_is() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join(NAME), b"damaged").unwrap();

    copy_aside(dir.path(), NAME, 1024).unwrap();

    assert_eq!(fs::read(dir.path().join(NAME)).unwrap(), b"damaged");
    let copies = copies(dir.path());
    assert_eq!(copies.len(), 1);
    assert_eq!(fs::read(&copies[0]).unwrap(), b"damaged");
}

#[test]
fn the_same_bytes_are_copied_once_however_often_it_is_asked() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join(NAME), b"damaged").unwrap();

    for _ in 0..4 {
        copy_aside(dir.path(), NAME, 1024).unwrap();
    }

    assert_eq!(copies(dir.path()).len(), 1);

    // Other damage is another copy, and the first stays.
    fs::write(dir.path().join(NAME), b"damaged some other way").unwrap();
    copy_aside(dir.path(), NAME, 1024).unwrap();
    copy_aside(dir.path(), NAME, 1024).unwrap();

    assert_eq!(copies(dir.path()).len(), 2);
}

#[test]
fn a_file_larger_than_the_limit_is_copied_as_far_as_the_limit() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join(NAME), vec![b'x'; 100]).unwrap();

    copy_aside(dir.path(), NAME, 40).unwrap();
    copy_aside(dir.path(), NAME, 40).unwrap();

    let copies = copies(dir.path());
    assert_eq!(copies.len(), 1, "the same prefix is not copied again");
    assert_eq!(fs::read(&copies[0]).unwrap(), vec![b'x'; 40]);
}

#[test]
fn a_file_that_is_not_there_is_nothing_to_copy() {
    let dir = TempDir::new().unwrap();

    copy_aside(dir.path(), NAME, 1024).unwrap();

    assert_eq!(copies(dir.path()), Vec::<std::path::PathBuf>::new());
}

#[cfg(unix)]
#[test]
fn a_link_is_not_followed_and_nothing_of_where_it_points_is_copied() {
    let dir = TempDir::new().unwrap();
    let elsewhere = TempDir::new().unwrap();
    fs::write(elsewhere.path().join("secret"), b"not for the folder").unwrap();
    std::os::unix::fs::symlink(elsewhere.path().join("secret"), dir.path().join(NAME)).unwrap();

    let copied = copy_aside(dir.path(), NAME, 1024);

    assert!(copied.is_err());
    assert_eq!(copies(dir.path()), Vec::<std::path::PathBuf>::new());
}

#[cfg(unix)]
#[test]
fn a_copy_is_private_to_the_user() {
    use std::os::unix::fs::PermissionsExt;

    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join(NAME), b"damaged").unwrap();
    fs::set_permissions(dir.path().join(NAME), fs::Permissions::from_mode(0o644)).unwrap();

    copy_aside(dir.path(), NAME, 1024).unwrap();

    let mode = fs::metadata(&copies(dir.path())[0]).unwrap().permissions().mode();
    assert_eq!(mode & 0o077, 0, "{mode:o}");
}

#[test]
fn an_earlier_copy_of_the_same_bytes_is_found_among_nearly_as_many_copies_as_are_kept() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join(NAME), b"damaged").unwrap();
    copy_aside(dir.path(), NAME, 1024).unwrap();
    for n in 0..(MAX_COPIES - 2) {
        fs::write(
            dir.path().join(format!("{NAME}.bad-0-{n}")),
            format!("other damage {n}"),
        )
        .unwrap();
    }

    copy_aside(dir.path(), NAME, 1024).unwrap();

    assert_eq!(copies(dir.path()).len(), MAX_COPIES - 1);
}

#[test]
fn no_more_copies_are_made_once_as_many_as_are_kept_are_there() {
    let dir = TempDir::new().unwrap();
    for n in 0..MAX_COPIES {
        fs::write(
            dir.path().join(format!("{NAME}.bad-0-{n}")),
            format!("other damage {n}"),
        )
        .unwrap();
    }
    fs::write(dir.path().join(NAME), b"damaged yet another way").unwrap();

    copy_aside(dir.path(), NAME, 1024).unwrap();

    assert_eq!(copies(dir.path()).len(), MAX_COPIES);
    assert_eq!(fs::read(dir.path().join(NAME)).unwrap(), b"damaged yet another way");
}
