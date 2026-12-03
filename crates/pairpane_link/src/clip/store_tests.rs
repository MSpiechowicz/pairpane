//! The clipboard settings: what they keep, what they refuse and how they are written.

use std::fs;
use std::path::{Path, PathBuf};

use iroh::{EndpointId, SecretKey};
use pretty_assertions::assert_eq;
use serde_json::json;
use tempfile::TempDir;

use super::{CLIP_FILE_NAME, ClipSetting, ClipStore};
use crate::error::Error;

fn id() -> EndpointId {
    SecretKey::generate().public()
}

fn file(dir: &Path) -> PathBuf {
    dir.join(CLIP_FILE_NAME)
}

fn asides(dir: &Path) -> Vec<String> {
    fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("link-clipboard.json.bad-"))
        .collect()
}

fn written(dir: &Path) -> serde_json::Value {
    serde_json::from_slice(&fs::read(file(dir)).unwrap()).unwrap()
}

/// A device that the clipboard is kept in step with, and the settings that say so.
fn synced(dir: &Path) -> (EndpointId, ClipStore) {
    let node = id();
    let mut store = ClipStore::open(dir).unwrap();
    store.set_sync(&node, true).unwrap();

    (node, store)
}

#[test]
fn a_device_with_no_entry_is_accepted_and_no_file_is_made() {
    let dir = TempDir::new().unwrap();
    let store = ClipStore::open(dir.path()).unwrap();

    assert_eq!(
        store.setting(&id()),
        ClipSetting {
            accept: true,
            sync: false
        }
    );
    assert!(!file(dir.path()).exists());
}

#[test]
fn a_turned_off_device_stays_off_after_a_restart_and_the_others_are_unchanged() {
    let dir = TempDir::new().unwrap();
    let (off, other) = (id(), id());
    let mut store = ClipStore::open(dir.path()).unwrap();

    let setting = store.set_accept(&off, false).unwrap();

    assert!(!setting.accept);
    let again = ClipStore::open(dir.path()).unwrap();
    assert_eq!((again.accepts(&off), again.accepts(&other)), (false, true));
    assert_eq!(
        written(dir.path()),
        json!({"version": 1, "devices": {off.to_string(): {"accept": false, "sync": false}}})
    );
}

#[test]
fn turning_a_device_back_on_drops_its_entry() {
    let dir = TempDir::new().unwrap();
    let node = id();
    let mut store = ClipStore::open(dir.path()).unwrap();
    store.set_accept(&node, false).unwrap();

    store.set_accept(&node, true).unwrap();

    assert_eq!(written(dir.path()), json!({"version": 1, "devices": {}}));
    assert!(store.accepts(&node));
}

#[test]
fn the_sync_choice_round_trips_beside_accept() {
    let dir = TempDir::new().unwrap();
    let node = id();
    let mut store = ClipStore::open(dir.path()).unwrap();

    let setting = store.set_sync(&node, true).unwrap();

    assert_eq!(
        setting,
        ClipSetting {
            accept: true,
            sync: true
        }
    );
    let again = ClipStore::open(dir.path()).unwrap();
    assert_eq!(again.setting(&node), setting);
    assert_eq!(again.synced(), vec![node]);
}

#[test]
fn turning_sync_on_also_accepts() {
    let dir = TempDir::new().unwrap();
    let node = id();
    let mut store = ClipStore::open(dir.path()).unwrap();
    store.set_accept(&node, false).unwrap();

    let setting = store.set_sync(&node, true).unwrap();

    assert_eq!(
        setting,
        ClipSetting {
            accept: true,
            sync: true
        }
    );
    assert!(store.accepts(&node) && store.syncs(&node));
    assert_eq!(
        written(dir.path()),
        json!({"version": 1, "devices": {node.to_string(): {"accept": true, "sync": true}}})
    );
}

#[test]
fn turning_sync_off_keeps_the_clipboard_accepted_and_drops_the_entry() {
    let dir = TempDir::new().unwrap();
    let (node, mut store) = synced(dir.path());

    let setting = store.set_sync(&node, false).unwrap();

    assert_eq!(
        setting,
        ClipSetting {
            accept: true,
            sync: false
        }
    );
    assert_eq!(written(dir.path()), json!({"version": 1, "devices": {}}));
    assert_eq!(store.synced(), vec![]);
}

#[test]
fn turning_accept_off_turns_sync_off() {
    let dir = TempDir::new().unwrap();
    let (node, mut store) = synced(dir.path());

    let setting = store.set_accept(&node, false).unwrap();

    assert_eq!(
        setting,
        ClipSetting {
            accept: false,
            sync: false
        }
    );
    assert!(!store.syncs(&node));
    assert_eq!(
        written(dir.path()),
        json!({"version": 1, "devices": {node.to_string(): {"accept": false, "sync": false}}})
    );
    // Turning the clipboard back on does not bring the keeping in step back.
    store.set_accept(&node, true).unwrap();
    assert!(!ClipStore::open(dir.path()).unwrap().syncs(&node));
}

#[test]
fn sync_without_accept_in_the_file_is_not_sync() {
    let dir = TempDir::new().unwrap();
    let (node, other) = (id(), id());
    let body = json!({"version": 1, "devices": {
        node.to_string(): {"accept": false, "sync": true},
        other.to_string(): {"accept": true, "sync": true},
    }});
    fs::write(file(dir.path()), body.to_string()).unwrap();

    let store = ClipStore::open(dir.path()).unwrap();

    assert_eq!(
        store.setting(&node),
        ClipSetting {
            accept: false,
            sync: false
        }
    );
    assert!(!store.syncs(&node));
    assert_eq!(store.synced(), vec![other]);
}

#[test]
fn damaged_or_locked_file_syncs_nobody() {
    let node = id();
    for (what, bytes) in [
        ("damaged", b"{ not json".to_vec()),
        ("too new", json!({"version": 2, "devices": {}}).to_string().into_bytes()),
        (
            "unreadable entry",
            json!({"version": 1, "devices": {node.to_string(): {"sync": "yes"}}})
                .to_string()
                .into_bytes(),
        ),
    ] {
        let dir = TempDir::new().unwrap();
        fs::write(file(dir.path()), bytes).unwrap();

        let store = ClipStore::open(dir.path()).unwrap();

        assert!(!store.syncs(&node), "{what}");
        assert_eq!(store.synced(), vec![], "{what}");
    }
}

#[test]
fn forgetting_a_device_removes_its_entry_and_says_whether_there_was_one() {
    let dir = TempDir::new().unwrap();
    let node = id();
    let mut store = ClipStore::open(dir.path()).unwrap();
    store.set_accept(&node, false).unwrap();

    assert_eq!(store.forget(&node).unwrap(), true);
    assert_eq!(store.forget(&node).unwrap(), false);

    assert!(store.accepts(&node));
    assert!(ClipStore::open(dir.path()).unwrap().accepts(&node));
}

#[test]
fn an_entry_that_leaves_out_accept_is_accepted() {
    let dir = TempDir::new().unwrap();
    let node = id();
    let body = json!({"version": 1, "devices": {node.to_string(): {"sync": true}}});
    fs::write(file(dir.path()), body.to_string()).unwrap();

    let setting = ClipStore::open(dir.path()).unwrap().setting(&node);

    assert_eq!(
        setting,
        ClipSetting {
            accept: true,
            sync: true
        }
    );
}

#[test]
fn a_file_that_cannot_be_read_is_copied_aside_and_no_device_is_accepted_until_turned_on() {
    let node = id();
    let bad_key = json!({"version": 1, "devices": {"not a key": {"accept": true}}}).to_string();
    let unknown_entry_field =
        json!({"version": 1, "devices": {node.to_string(): {"accept": true, "x": 1}}}).to_string();
    let too_large = format!(r#"{{"version": 1, "pad": "{}"}}"#, "x".repeat(256 * 1024));
    let damaged = [
        "not json at all".to_owned(),
        r#"{"version": 0, "devices": {}}"#.to_owned(),
        r#"{"devices": {}}"#.to_owned(),
        r#"{"version": 1, "unknown": true}"#.to_owned(),
        bad_key,
        unknown_entry_field,
        too_large,
    ];

    for bytes in damaged {
        let dir = TempDir::new().unwrap();
        fs::write(file(dir.path()), &bytes).unwrap();

        let store = ClipStore::open(dir.path()).unwrap();

        assert!(!store.is_locked(), "{bytes:.60}");
        assert!(!store.accepts(&node), "{bytes:.60}");
        assert!(!store.accepts(&id()), "{bytes:.60}");
        assert_eq!(asides(dir.path()).len(), 1, "{bytes:.60}");
        // A file larger than the limit is kept as far as the limit.
        let kept = fs::read_to_string(dir.path().join(&asides(dir.path())[0])).unwrap();
        assert_eq!(kept, bytes[..bytes.len().min(256 * 1024)], "{bytes:.60}");
    }
}

#[test]
fn a_damaged_file_that_is_already_kept_aside_is_not_kept_again_by_another_start() {
    let dir = TempDir::new().unwrap();
    fs::write(file(dir.path()), b"garbage").unwrap();
    // An earlier start copied it, and could not write the new file over it.
    fs::write(dir.path().join("link-clipboard.json.bad-1700000000000"), b"garbage").unwrap();

    ClipStore::open(dir.path()).unwrap();

    assert_eq!(asides(dir.path()), ["link-clipboard.json.bad-1700000000000"]);
    assert_eq!(written(dir.path())["default_accept"], json!(false));
}

#[cfg(unix)]
#[test]
fn a_damaged_file_that_is_a_link_is_not_copied_and_stays_damaged() {
    let dir = TempDir::new().unwrap();
    let elsewhere = TempDir::new().unwrap();
    fs::write(elsewhere.path().join("target"), b"garbage").unwrap();
    std::os::unix::fs::symlink(elsewhere.path().join("target"), file(dir.path())).unwrap();
    let node = id();

    let store = ClipStore::open(dir.path()).unwrap();

    assert!(!store.accepts(&node));
    assert!(asides(dir.path()).is_empty());
    assert!(file(dir.path()).is_symlink());
}

#[test]
fn after_a_damaged_file_a_device_stays_off_across_restarts_until_it_is_turned_on() {
    let dir = TempDir::new().unwrap();
    let (on, never_chosen) = (id(), id());
    fs::write(file(dir.path()), b"garbage").unwrap();
    drop(ClipStore::open(dir.path()).unwrap());

    // Nothing was chosen since: a restart does not bring the devices back.
    let mut store = ClipStore::open(dir.path()).unwrap();
    assert!(!store.accepts(&on));
    assert_eq!(asides(dir.path()).len(), 1);

    store.set_accept(&on, true).unwrap();

    assert_eq!(written(dir.path())["default_accept"], json!(false));
    let again = ClipStore::open(dir.path()).unwrap();
    assert_eq!((again.accepts(&on), again.accepts(&never_chosen)), (true, false));
}

#[test]
fn a_file_of_a_newer_version_locks_the_settings_and_is_left_as_it_is() {
    let dir = TempDir::new().unwrap();
    let node = id();
    let newer = json!({"version": 2, "something": "new"}).to_string();
    fs::write(file(dir.path()), &newer).unwrap();

    let mut store = ClipStore::open(dir.path()).unwrap();

    assert!(store.is_locked());
    assert!(!store.accepts(&node));
    assert!(matches!(store.set_accept(&node, true), Err(Error::ClipLocked)));
    assert!(matches!(store.set_sync(&node, true), Err(Error::ClipLocked)));
    assert_eq!(store.forget(&node).unwrap(), false);
    assert_eq!(fs::read_to_string(file(dir.path())).unwrap(), newer);
    assert!(asides(dir.path()).is_empty());
}

#[test]
fn a_failed_write_changes_nothing() {
    let dir = TempDir::new().unwrap();
    let node = id();
    let mut store = ClipStore::open(&dir.path().join("gone")).unwrap();
    fs::write(dir.path().join("gone"), b"a file where the folder was").unwrap();

    assert!(matches!(store.set_accept(&node, false), Err(Error::Io(_))));

    assert!(store.accepts(&node));
}

/// Makes the folder read only, so nothing can be created in it. `false` when that is not enforced (a process that may
/// write anywhere), and then a test that needs it does nothing.
#[cfg(unix)]
fn read_only(dir: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;

    fs::set_permissions(dir, fs::Permissions::from_mode(0o555)).unwrap();
    if fs::write(dir.join("probe"), b"x").is_ok() {
        fs::remove_file(dir.join("probe")).unwrap();
        fs::set_permissions(dir, fs::Permissions::from_mode(0o755)).unwrap();

        return false;
    }

    true
}

#[cfg(unix)]
fn writable(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;

    fs::set_permissions(dir, fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
#[test]
fn a_damaged_file_that_cannot_be_replaced_still_turns_everyone_away_across_restarts() {
    let dir = TempDir::new().unwrap();
    let node = id();
    fs::write(file(dir.path()), b"garbage").unwrap();
    if !read_only(dir.path()) {
        return;
    }

    let first = ClipStore::open(dir.path()).unwrap();
    let second = ClipStore::open(dir.path()).unwrap();
    let change = ClipStore::open(dir.path()).unwrap().set_accept(&node, true);

    // Nothing could be written: the damaged file is still the file, so the next start meets it as damaged again instead of
    // finding none (which accepts everyone).
    assert_eq!((first.accepts(&node), second.accepts(&node)), (false, false));
    assert!(change.is_err());
    assert_eq!(fs::read(file(dir.path())).unwrap(), b"garbage");

    writable(dir.path());
    let recovered = ClipStore::open(dir.path()).unwrap();
    assert!(!recovered.accepts(&node));
    assert_eq!(written(dir.path())["default_accept"], json!(false));
    assert_eq!(asides(dir.path()).len(), 1);
    assert!(!ClipStore::open(dir.path()).unwrap().accepts(&node));
}
