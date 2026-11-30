//! A file of saved connections that cannot be used is reported and never changed; the files a write leaves and makes.

use std::fs;

use pairpane_core::model::{SavedSite, sites_file_bytes};
use pretty_assertions::assert_eq;

use crate::saved_tests::{DAMAGED, NEWER, Rig, many, site};
use crate::{MAX_SAVED, MAX_SAVED_FILE_BYTES, new_site_id};

#[test]
fn a_file_that_cannot_be_used_is_reported_and_left_alone() {
    let rig = Rig::new();
    let good = site("Good");
    let with = |records: &[SavedSite]| sites_file_bytes(records).expect("bytes");
    let renamed = |name: &str| SavedSite {
        name: name.to_owned(),
        ..good.clone()
    };
    let padding = |size: usize| {
        let mut padded = b"{\"version\":1,\"sites\":[]}".to_vec();

        padded.resize(size, b' ');
        padded
    };
    let unknown = format!(
        "{{\"version\":1,\"sites\":[{}]}}",
        serde_json_like(&good, ",\"password\":\"correct horse\"")
    );

    let damaged: Vec<(&str, Vec<u8>)> = vec![
        ("empty", Vec::new()),
        ("not json", b"sites: none".to_vec()),
        ("version 0", br#"{"version":0,"sites":[]}"#.to_vec()),
        ("no sites", br#"{"version":1}"#.to_vec()),
        ("unknown top-level field", br#"{"version":1,"sites":[],"x":1}"#.to_vec()),
        ("unknown record field", unknown.into_bytes()),
        ("not normalized", with(&[renamed(" Good ")])),
        ("empty name", with(&[renamed("")])),
        (
            "duplicate id",
            with(&[
                good.clone(),
                SavedSite {
                    name: "Other".to_owned(),
                    ..good.clone()
                },
            ]),
        ),
        (
            "duplicate name",
            with(&[
                good.clone(),
                SavedSite {
                    id: new_site_id().expect("id"),
                    name: "GOOD".to_owned(),
                    ..good.clone()
                },
            ]),
        ),
        ("201 records", with(&many(MAX_SAVED + 1))),
        ("over 64 KiB", padding(MAX_SAVED_FILE_BYTES as usize + 1)),
    ];

    for (what, bytes) in damaged {
        rig.write(&bytes);
        assert_eq!(rig.book.list().expect_err(what).to_string(), DAMAGED, "{what}");
        rig.assert_unusable(DAMAGED);
    }

    // Exactly the limit is still a file.
    rig.write(&padding(MAX_SAVED_FILE_BYTES as usize));
    assert_eq!(rig.book.list().expect("listed"), Vec::new());

    rig.write(br#"{"version":2,"sites":[],"groups":[1]}"#);
    rig.assert_unusable(NEWER);
}

/// A record's JSON with `extra` before its closing brace.
fn serde_json_like(site: &SavedSite, extra: &str) -> String {
    let text = String::from_utf8(sites_file_bytes(std::slice::from_ref(site)).expect("bytes")).expect("text");
    let record = text.lines().nth(1).expect("the record").trim();

    format!("{}{extra}}}", record.strip_suffix('}').expect("an object"))
}

#[test]
fn stale_temporary_files_go_before_a_write_and_none_is_left() {
    let rig = Rig::new();

    fs::create_dir_all(rig.folder()).expect("folder");
    fs::write(rig.folder().join(".sites.json.tmp-0123456789abcdef"), b"half").expect("stale");
    fs::write(rig.folder().join(".sites.json.tmp-"), b"half").expect("stale");
    fs::write(rig.folder().join("settings.json"), b"{}").expect("others stay");
    fs::write(rig.folder().join(".other.json.tmp-1"), b"x").expect("others stay");

    rig.book.put(site("Work")).expect("saved");
    rig.book.put(site("Home")).expect("saved");

    assert_eq!(rig.names(), [".other.json.tmp-1", "settings.json", "sites.json"]);
}

#[cfg(unix)]
#[test]
fn the_file_is_private_and_so_is_a_folder_that_was_made() {
    use std::os::unix::fs::PermissionsExt;

    let rig = Rig::new();

    rig.book.put(site("Work")).expect("saved");

    let mode = |path: std::path::PathBuf| fs::metadata(path).expect("metadata").permissions().mode() & 0o777;

    assert_eq!(mode(rig.file()), 0o600);
    assert_eq!(mode(rig.folder()), 0o700);
}

#[cfg(unix)]
#[test]
fn a_link_a_pipe_and_a_folder_are_a_damaged_file() {
    let rig = Rig::new();

    // A link, even to a good file, is not read and is not replaced.
    fs::create_dir_all(rig.folder()).expect("folder");
    fs::write(
        rig.dir.path().join("real.json"),
        sites_file_bytes(&[site("Good")]).expect("bytes"),
    )
    .expect("real");
    std::os::unix::fs::symlink(rig.dir.path().join("real.json"), rig.file()).expect("link");

    assert_eq!(rig.book.list().expect_err("a link").to_string(), DAMAGED);
    assert_eq!(rig.book.put(site("Work")).expect_err("refused").to_string(), DAMAGED);
    assert_eq!(
        fs::read_link(rig.file()).expect("still a link"),
        rig.dir.path().join("real.json")
    );
    assert!(
        fs::read_to_string(rig.dir.path().join("real.json"))
            .expect("real")
            .contains("Good")
    );

    fs::remove_file(rig.file()).expect("unlinked");

    // A pipe is never waited for.
    let made = std::process::Command::new("mkfifo")
        .arg(rig.file())
        .status()
        .expect("mkfifo runs");

    assert!(made.success());

    let started = std::time::Instant::now();

    assert_eq!(rig.book.list().expect_err("a pipe").to_string(), DAMAGED);
    assert_eq!(rig.book.put(site("Work")).expect_err("refused").to_string(), DAMAGED);
    assert!(started.elapsed() < std::time::Duration::from_secs(5));

    fs::remove_file(rig.file()).expect("removed");
    fs::create_dir(rig.file()).expect("a folder");

    assert_eq!(rig.book.list().expect_err("a folder").to_string(), DAMAGED);
}

#[cfg(unix)]
#[test]
fn a_write_that_fails_says_so_without_the_path_and_leaves_the_file() {
    use std::os::unix::fs::PermissionsExt;

    let rig = Rig::new();

    rig.book.put(site("Work")).expect("saved");

    let before = rig.bytes();

    fs::set_permissions(rig.folder(), fs::Permissions::from_mode(0o500)).expect("read-only");

    // A user who is root writes there whatever the mode says: nothing to see then.
    let root = fs::write(rig.folder().join("probe"), b"").is_ok();
    let result = rig.book.put(site("Home"));

    fs::set_permissions(rig.folder(), fs::Permissions::from_mode(0o700)).expect("writable");

    if !root {
        let error = result.expect_err("not written");

        assert_eq!(error.kind(), std::io::ErrorKind::Other);
        assert_eq!(error.to_string(), "The saved connections could not be saved.");
        assert_eq!(rig.bytes(), before);
    }
}
