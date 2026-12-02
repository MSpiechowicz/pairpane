//! The sharing store: what it keeps, what it refuses and how it is written.

use std::fs;
use std::path::{Path, PathBuf};

use iroh::{EndpointId, SecretKey};
use pairpane_core::model::{ShareAccess, SharingChange};
use pretty_assertions::assert_eq;
use tempfile::TempDir;

use super::{MAX_FOLDERS, SHARING_FILE_NAME, SharingStore, check_share_name};
use crate::error::Error;

pub(super) fn id() -> EndpointId {
    SecretKey::generate().public()
}

pub(super) fn file(dir: &Path) -> PathBuf {
    dir.join(SHARING_FILE_NAME)
}

pub(super) fn folder(parent: &TempDir, name: &str) -> PathBuf {
    let path = parent.path().join(name);
    fs::create_dir_all(&path).unwrap();

    path
}

/// A store in `dir` that shares `path` with `node`, read-only.
fn store_sharing(dir: &TempDir, node: &EndpointId, path: &Path) -> SharingStore {
    let mut store = SharingStore::open(dir.path()).unwrap();
    store.add_folder(node, path, false).unwrap();

    store
}

pub(super) fn set_access(store: &mut SharingStore, node: &EndpointId, access: ShareAccess) {
    store.change(node, SharingChange::Access { access }).unwrap();
}

pub(super) fn names(store: &SharingStore, node: &EndpointId) -> Vec<String> {
    store
        .sharing(node)
        .folders
        .into_iter()
        .map(|folder| folder.name)
        .collect()
}

#[test]
fn a_device_with_no_entry_may_reach_the_inbox_only() {
    let dir = TempDir::new().unwrap();
    let store = SharingStore::open(dir.path()).unwrap();
    let node = id();

    let sharing = store.sharing(&node);

    assert_eq!((sharing.access, sharing.folders.len()), (ShareAccess::Inbox, 0));
    assert_eq!(sharing.node_id, node.to_string());
    assert!(!file(dir.path()).exists());
    assert_eq!(store.inbox(), None);
}

#[test]
fn changes_are_kept_across_a_restart() {
    let dir = TempDir::new().unwrap();
    let shared = TempDir::new().unwrap();
    let (first, second) = (id(), id());

    let mut store = SharingStore::open(dir.path()).unwrap();
    set_access(&mut store, &first, ShareAccess::Folders);
    store.add_folder(&first, &folder(&shared, "Photos"), false).unwrap();
    store.add_folder(&first, &folder(&shared, "Music"), true).unwrap();
    store
        .change(
            &first,
            SharingChange::Writable {
                name: "photos".to_owned(),
                writable: true,
            },
        )
        .unwrap();
    set_access(&mut store, &second, ShareAccess::Full);
    store
        .change(
            &first,
            SharingChange::Remove {
                name: "Music".to_owned(),
            },
        )
        .unwrap();

    let again = SharingStore::open(dir.path()).unwrap();

    assert_eq!(again.sharing(&first), store.sharing(&first));
    assert_eq!(again.sharing(&first).access, ShareAccess::Folders);
    assert_eq!(names(&again, &first), ["Photos"]);
    assert!(again.sharing(&first).folders[0].writable);
    assert_eq!(again.sharing(&second).access, ShareAccess::Full);
}

#[test]
fn the_file_has_the_documented_shape_and_is_private() {
    let dir = TempDir::new().unwrap();
    let shared = TempDir::new().unwrap();
    let node = id();

    store_sharing(&dir, &node, &folder(&shared, "Photos"));

    let value: serde_json::Value = serde_json::from_slice(&fs::read(file(dir.path())).unwrap()).unwrap();
    assert_eq!(value["version"], 2);
    assert_eq!(value["inbox"], serde_json::Value::Null);
    let entry = &value["devices"][node.to_string()];
    assert_eq!(entry["access"], "inbox");
    assert_eq!(entry["folders"][0]["name"], "Photos");
    assert_eq!(entry["folders"][0]["writable"], false);
    assert!(entry["folders"][0]["path"].as_str().unwrap().ends_with("Photos"));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let mode = fs::metadata(file(dir.path())).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

#[test]
fn a_device_back_at_the_default_leaves_no_entry() {
    let dir = TempDir::new().unwrap();
    let node = id();

    let mut store = SharingStore::open(dir.path()).unwrap();
    set_access(&mut store, &node, ShareAccess::Full);
    set_access(&mut store, &node, ShareAccess::Inbox);

    let value: serde_json::Value = serde_json::from_slice(&fs::read(file(dir.path())).unwrap()).unwrap();
    assert!(value["devices"].as_object().unwrap().is_empty());
}

#[test]
fn folder_names_are_made_unique_without_regard_to_case() {
    let dir = TempDir::new().unwrap();
    let (one, two, three) = (
        TempDir::new().unwrap(),
        TempDir::new().unwrap(),
        TempDir::new().unwrap(),
    );
    let node = id();

    let mut store = SharingStore::open(dir.path()).unwrap();
    store.add_folder(&node, &folder(&one, "Photos"), false).unwrap();
    store.add_folder(&node, &folder(&two, "photos"), false).unwrap();
    store.add_folder(&node, &folder(&three, "PHOTOS"), false).unwrap();

    assert_eq!(names(&store, &node), ["Photos", "photos 2", "PHOTOS 3"]);
}

#[test]
fn a_folder_called_like_a_root_gets_another_name() {
    let dir = TempDir::new().unwrap();
    let shared = TempDir::new().unwrap();
    let node = id();

    let store = store_sharing(&dir, &node, &folder(&shared, "Inbox"));

    assert_eq!(names(&store, &node), ["Folder"]);
}

#[test]
fn a_folder_that_cannot_be_opened_is_not_shared() {
    let dir = TempDir::new().unwrap();
    let shared = TempDir::new().unwrap();
    let node = id();
    let mut store = SharingStore::open(dir.path()).unwrap();

    let missing = store.add_folder(&node, &shared.path().join("missing"), false);
    let relative = store.add_folder(&node, Path::new("relative/folder"), false);
    let plain_file = shared.path().join("a file");
    fs::write(&plain_file, b"x").unwrap();
    let not_a_folder = store.add_folder(&node, &plain_file, false);

    assert!(matches!(missing, Err(Error::InvalidShare)));
    assert!(matches!(relative, Err(Error::InvalidShare)));
    assert!(matches!(not_a_folder, Err(Error::InvalidShare)));
    assert!(store.sharing(&node).folders.is_empty());
    assert!(!file(dir.path()).exists());
}

#[test]
fn a_device_has_at_most_thirty_two_folders() {
    let dir = TempDir::new().unwrap();
    let shared = TempDir::new().unwrap();
    let node = id();
    let mut store = SharingStore::open(dir.path()).unwrap();

    for index in 0..MAX_FOLDERS {
        store
            .add_folder(&node, &folder(&shared, &format!("f{index}")), false)
            .unwrap();
    }
    let more = store.add_folder(&node, &folder(&shared, "one more"), false);

    assert!(matches!(more, Err(Error::TooManyShares)));
    assert_eq!(store.sharing(&node).folders.len(), MAX_FOLDERS);
}

#[test]
fn a_folder_that_is_not_shared_is_unknown() {
    let dir = TempDir::new().unwrap();
    let node = id();
    let mut store = SharingStore::open(dir.path()).unwrap();

    let removed = store.change(
        &node,
        SharingChange::Remove {
            name: "Nothing".to_owned(),
        },
    );
    let changed = store.change(
        &node,
        SharingChange::Writable {
            name: "Nothing".to_owned(),
            writable: true,
        },
    );

    assert!(matches!(removed, Err(Error::UnknownShare)));
    assert!(matches!(changed, Err(Error::UnknownShare)));
}

#[test]
fn share_names_follow_the_rules_of_device_names_and_leave_the_roots_alone() {
    for good in ["Photos", "  Family trip  ", "Fotos 2024", "Ünïcode"] {
        assert!(check_share_name(good).is_ok(), "{good:?}");
    }

    let too_long = "x".repeat(65);
    for bad in [
        "",
        "  ",
        too_long.as_str(),
        "a\nb",
        "zero\u{200B}width",
        "a/b",
        "NUL",
        "con.txt",
        "ends.",
        "a:b",
        "Inbox",
        "HOME",
        "computer",
        "Drive C",
        "drive z",
    ] {
        assert!(matches!(check_share_name(bad), Err(Error::InvalidShare)), "{bad:?}");
    }
    assert_eq!(check_share_name("Drive CD").unwrap(), "Drive CD");
}

#[test]
fn a_damaged_file_is_moved_aside_and_everything_is_the_inbox_only() {
    let dir = TempDir::new().unwrap();
    let node = id();
    fs::write(file(dir.path()), b"{ not json").unwrap();

    let store = SharingStore::open(dir.path()).unwrap();

    assert_eq!(store.sharing(&node).access, ShareAccess::Inbox);
    assert!(!file(dir.path()).exists());
    let aside: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("link-sharing.json.bad-")
        })
        .collect();
    assert_eq!(aside.len(), 1);
    assert_eq!(fs::read(aside[0].path()).unwrap(), b"{ not json");
}

#[test]
fn records_that_are_not_allowed_make_the_file_damaged() {
    let node = id().to_string();
    let bad_records = [
        r#"{"version":1,"devices":{"not a node id":{"access":"full"}}}"#.to_owned(),
        format!(r#"{{"version":1,"devices":{{"{node}":{{"access":"everything"}}}}}}"#),
        format!(
            r#"{{"version":1,"devices":{{"{node}":{{"access":"folders","folders":[{{"name":"Inbox","path":"/tmp","writable":false}}]}}}}}}"#
        ),
        format!(
            r#"{{"version":1,"devices":{{"{node}":{{"access":"folders","folders":[{{"name":"A","path":"/tmp","writable":false}},{{"name":"a","path":"/tmp","writable":false}}]}}}}}}"#
        ),
        format!(
            r#"{{"version":1,"devices":{{"{node}":{{"access":"folders","folders":[{{"name":"A","path":"relative","writable":false}}]}}}}}}"#
        ),
        r#"{"version":1,"inbox":"relative"}"#.to_owned(),
        r#"{"version":1,"extra":true}"#.to_owned(),
        r#"{"devices":{}}"#.to_owned(),
        r#"{"version":0}"#.to_owned(),
    ];

    for text in bad_records {
        let dir = TempDir::new().unwrap();
        fs::write(file(dir.path()), &text).unwrap();

        let store = SharingStore::open(dir.path()).unwrap();

        assert!(!store.is_locked(), "{text}");
        assert!(!file(dir.path()).exists(), "{text}");
    }
}

#[test]
fn a_file_that_is_too_large_is_moved_aside_without_being_read() {
    let dir = TempDir::new().unwrap();
    fs::write(file(dir.path()), vec![b' '; 300 * 1024]).unwrap();

    let store = SharingStore::open(dir.path()).unwrap();

    assert!(!store.is_locked());
    assert!(!file(dir.path()).exists());
}

#[test]
fn a_file_of_a_newer_version_is_left_alone_and_nothing_beyond_the_inbox_is_shared() {
    let dir = TempDir::new().unwrap();
    let shared = TempDir::new().unwrap();
    let node = id();
    let newer = format!(r#"{{"version":3,"devices":{{"{node}":{{"access":"full","somethingNew":1}}}},"future":true}}"#);
    fs::write(file(dir.path()), &newer).unwrap();

    let mut store = SharingStore::open(dir.path()).unwrap();

    assert!(store.is_locked());
    assert_eq!(store.sharing(&node).access, ShareAccess::Inbox);
    assert!(matches!(
        store.change(
            &node,
            SharingChange::Access {
                access: ShareAccess::Full
            }
        ),
        Err(Error::SharingLocked)
    ));
    assert!(matches!(
        store.add_folder(&node, &folder(&shared, "Photos"), false),
        Err(Error::SharingLocked)
    ));
    assert_eq!(store.forget(&node).unwrap(), false);
    assert_eq!(fs::read_to_string(file(dir.path())).unwrap(), newer);
}

#[test]
fn forgetting_a_device_brings_it_back_to_the_inbox_only() {
    let dir = TempDir::new().unwrap();
    let node = id();
    let mut store = SharingStore::open(dir.path()).unwrap();
    set_access(&mut store, &node, ShareAccess::Full);

    assert_eq!(store.forget(&node).unwrap(), true);
    assert_eq!(store.forget(&node).unwrap(), false);

    assert_eq!(
        SharingStore::open(dir.path()).unwrap().sharing(&node).access,
        ShareAccess::Inbox
    );
}

/// Writes the sharing file as the first version wrote it: `access` and one writable folder `Photos` at `path`. Gives its text.
fn first_version_file(dir: &Path, node: &EndpointId, access: &str, path: &Path) -> String {
    let old = format!(
        r#"{{"version":1,"devices":{{"{node}":{{"access":"{access}","folders":[{{"name":"Photos","path":{},"writable":true}}]}}}}}}"#,
        serde_json::to_string(path.to_str().unwrap()).unwrap()
    );
    fs::write(file(dir), &old).unwrap();

    old
}

/// A file of the first version kept `writable` without asking, as a promise of read-only: it is read-only when loaded,
/// and writing is allowed again only by a change made now.
#[test]
fn a_folder_of_the_first_file_version_is_read_only_until_it_is_allowed_again() {
    let dir = TempDir::new().unwrap();
    let shared = TempDir::new().unwrap();
    let node = id();
    let path = folder(&shared, "Photos");
    let old = first_version_file(dir.path(), &node, "folders", &path);
    let mut store = SharingStore::open(dir.path()).unwrap();

    assert!(!store.is_locked());
    assert_eq!(store.sharing(&node).access, ShareAccess::Folders);
    assert!(!store.sharing(&node).folders[0].writable);
    // The file is not touched by loading it.
    assert_eq!(fs::read_to_string(file(dir.path())).unwrap(), old);

    // A change keeps it read-only in the file, now of the current version; writing is a change of its own.
    set_access(&mut store, &node, ShareAccess::Full);
    let again = SharingStore::open(dir.path()).unwrap();
    assert!(!again.sharing(&node).folders[0].writable);
    let value: serde_json::Value = serde_json::from_slice(&fs::read(file(dir.path())).unwrap()).unwrap();
    assert_eq!(value["version"], 2);

    let writable = SharingChange::Writable {
        name: "Photos".to_owned(),
        writable: true,
    };
    assert!(store.change(&node, writable).unwrap().folders[0].writable);
    assert!(SharingStore::open(dir.path()).unwrap().sharing(&node).folders[0].writable);
}

/// Full access of the first file version meant browsing the whole computer; now it lets a device change anything, so it is
/// not kept: the device keeps its folders (read-only) until full access is granted again.
#[test]
fn full_access_of_the_first_file_version_is_not_kept() {
    let dir = TempDir::new().unwrap();
    let shared = TempDir::new().unwrap();
    let node = id();
    let path = folder(&shared, "Photos");
    first_version_file(dir.path(), &node, "full", &path);
    let mut store = SharingStore::open(dir.path()).unwrap();

    assert_eq!(store.sharing(&node).access, ShareAccess::Folders);
    assert!(!store.sharing(&node).folders[0].writable);

    // Granting it again is a change made now, and is kept.
    set_access(&mut store, &node, ShareAccess::Full);
    assert_eq!(
        SharingStore::open(dir.path()).unwrap().sharing(&node).access,
        ShareAccess::Full
    );
}
