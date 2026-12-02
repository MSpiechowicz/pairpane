//! The Inbox in the sharing store: the folder the user chose, how it is kept and read, and what is refused.

use std::fs;
use std::path::{Path, PathBuf};

use pretty_assertions::assert_eq;
use tempfile::TempDir;

use super::tests::{file, folder, id, names, set_access};
use super::{SharingStore, chosen_inbox};
use crate::error::Error;
use pairpane_core::model::ShareAccess;

#[test]
fn the_inbox_the_user_chose_is_kept_as_it_was_written() {
    let dir = TempDir::new().unwrap();
    let node = id();
    let inbox = if cfg!(windows) { r"C:\Inbox" } else { "/srv/inbox" };
    fs::write(
        file(dir.path()),
        format!(r#"{{"version":1,"inbox":{}}}"#, serde_json::to_string(inbox).unwrap()),
    )
    .unwrap();

    let mut store = SharingStore::open(dir.path()).unwrap();
    set_access(&mut store, &node, ShareAccess::Full);

    assert_eq!(store.inbox(), Some(PathBuf::from(inbox)));
    assert_eq!(
        SharingStore::open(dir.path()).unwrap().inbox(),
        Some(PathBuf::from(inbox))
    );
}

fn absolute(name: &str) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(format!(r"C:\{name}"))
    } else {
        PathBuf::from(format!("/srv/{name}"))
    }
}

#[test]
fn the_inbox_is_chosen_kept_across_a_restart_and_reset_to_the_default() {
    let dir = TempDir::new().unwrap();
    let mut store = SharingStore::open(dir.path()).unwrap();
    assert_eq!(store.inbox(), None);

    store.set_inbox(Some(&absolute("box"))).unwrap();

    assert_eq!(store.inbox(), Some(absolute("box")));
    assert_eq!(SharingStore::open(dir.path()).unwrap().inbox(), Some(absolute("box")));
    assert_eq!(chosen_inbox(dir.path()).unwrap(), Some(absolute("box")));
    let value: serde_json::Value = serde_json::from_slice(&fs::read(file(dir.path())).unwrap()).unwrap();
    assert_eq!(value["inbox"], absolute("box").to_str().unwrap());

    store.set_inbox(None).unwrap();

    assert_eq!(store.inbox(), None);
    assert_eq!(SharingStore::open(dir.path()).unwrap().inbox(), None);
    assert_eq!(chosen_inbox(dir.path()).unwrap(), None);
}

#[test]
fn the_inbox_and_what_is_shared_with_the_devices_are_kept_together() {
    let dir = TempDir::new().unwrap();
    let shared = TempDir::new().unwrap();
    let node = id();
    let mut store = SharingStore::open(dir.path()).unwrap();

    store.add_folder(&node, &folder(&shared, "Photos"), true).unwrap();
    store.set_inbox(Some(&absolute("box"))).unwrap();
    set_access(&mut store, &node, ShareAccess::Folders);

    let again = SharingStore::open(dir.path()).unwrap();
    assert_eq!(again.inbox(), Some(absolute("box")));
    assert_eq!(names(&again, &node), ["Photos"]);
    assert_eq!(again.sharing(&node).access, ShareAccess::Folders);

    // Forgetting a device leaves the Inbox where it is.
    store.forget(&node).unwrap();
    assert_eq!(SharingStore::open(dir.path()).unwrap().inbox(), Some(absolute("box")));
}

#[test]
fn an_inbox_that_is_not_an_absolute_path_is_refused() {
    let dir = TempDir::new().unwrap();
    let mut store = SharingStore::open(dir.path()).unwrap();

    for bad in ["", "relative", "./here", "../there"] {
        assert!(
            matches!(store.set_inbox(Some(Path::new(bad))), Err(Error::InvalidShare)),
            "{bad:?}"
        );
    }

    assert_eq!(store.inbox(), None);
    assert!(!file(dir.path()).exists());
}

#[cfg(unix)]
#[test]
fn an_inbox_that_is_not_text_is_refused() {
    use std::os::unix::ffi::OsStrExt;

    let dir = TempDir::new().unwrap();
    let mut store = SharingStore::open(dir.path()).unwrap();
    let bytes = Path::new(std::ffi::OsStr::from_bytes(b"/srv/\xff\xfe"));

    assert!(matches!(store.set_inbox(Some(bytes)), Err(Error::InvalidShare)));
    assert_eq!(store.inbox(), None);
}

#[test]
fn a_file_of_a_newer_version_does_not_take_a_new_inbox() {
    let dir = TempDir::new().unwrap();
    let newer = r#"{"version":3,"inbox":"/srv/future","devices":{}}"#;
    fs::write(file(dir.path()), newer).unwrap();
    let mut store = SharingStore::open(dir.path()).unwrap();

    assert!(matches!(
        store.set_inbox(Some(&absolute("box"))),
        Err(Error::SharingLocked)
    ));
    assert!(matches!(store.set_inbox(None), Err(Error::SharingLocked)));

    assert_eq!(fs::read_to_string(file(dir.path())).unwrap(), newer);
    // What this version cannot read it does not use: the default Inbox stands.
    assert_eq!(store.inbox(), None);
    assert_eq!(chosen_inbox(dir.path()).unwrap(), None);
}

#[test]
fn the_chosen_inbox_is_read_without_touching_the_file() {
    let dir = TempDir::new().unwrap();

    // No file: the default.
    assert_eq!(chosen_inbox(dir.path()).unwrap(), None);
    assert!(!file(dir.path()).exists());

    // A file that cannot be used is not moved aside by a read, which holds no lock on the folder.
    for text in [
        "{ not json".to_owned(),
        r#"{"version":1,"inbox":"relative"}"#.to_owned(),
    ] {
        fs::write(file(dir.path()), &text).unwrap();

        assert_eq!(chosen_inbox(dir.path()).unwrap(), None, "{text}");
        assert_eq!(fs::read_to_string(file(dir.path())).unwrap(), text);
    }
    fs::write(file(dir.path()), vec![b' '; 300 * 1024]).unwrap();
    assert_eq!(chosen_inbox(dir.path()).unwrap(), None);
    assert!(file(dir.path()).exists());
}
