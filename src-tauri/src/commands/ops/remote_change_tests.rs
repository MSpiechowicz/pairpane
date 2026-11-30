//! Tests of `ops_remote_delete`, `ops_remote_rename` and `ops_remote_mkdir`: what is refused on the command's thread
//! before a thread or the server is asked, the job a delete is given, and the texts of the failures. The tests that
//! need `rename_on_server` and `make_server_folders` to do their work are ignored until they do.

use std::io;

use pairpane_core::model::{IpcErrorCode, OpKind, SiteId};
use pairpane_core::ops::{MAX_FOLDER_DEPTH, MAX_NAME_UNITS, MAX_NAMES};
use tauri::async_runtime::block_on;

use super::remote_change::{make_folders, rename, server_change_error};
use super::remote_tests::refused;
use super::tests::{added_job, running, wait_for_end};
use super::*;
use crate::commands::remote::Remotes;
use crate::commands::remote::fixtures::{self, Fixture};
use crate::commands::testing::names;

/// `ops_remote_delete` as the page calls it.
fn delete(ops: &Ops, remotes: &Remotes, site: SiteId, dir: &str, list: &[&str]) -> CommandResult<JobId> {
    block_on(ops.remote_delete(remotes, site, dir.to_owned(), names(list)))
}

/// `ops_remote_rename` as the page calls it.
fn rename_item(remotes: &Remotes, site: SiteId, dir: &str, from: &str, to: &str) -> CommandResult<()> {
    block_on(rename(remotes, site, dir.to_owned(), from.to_owned(), to.to_owned()))
}

/// `ops_remote_mkdir` as the page calls it.
fn make(remotes: &Remotes, site: SiteId, dir: &str, name: &str) -> CommandResult<String> {
    block_on(make_folders(remotes, site, dir.to_owned(), name.to_owned()))
}

/// What a refusal says, which must name neither the server nor where it keeps its files.
fn said(error: &CommandError, fixture: &Fixture) -> String {
    let text = format!("{error:?}");

    assert!(!text.contains("127.0.0.1"), "{text}");
    assert!(!text.contains(&*fixture.server.root.path().to_string_lossy()), "{text}");

    text
}

/// The names a server item may not have, as a path of one part.
fn bad_names() -> Vec<String> {
    let mut bad: Vec<String> = [
        "",
        ".",
        "..",
        "a/b",
        "/etc",
        "nul\0",
        "a\\b",
        "a\\..\\..\\x",
        "...",
        "x.",
        "x ",
        "x. .",
        "D:",
        "a::$DATA",
        "LONGNA~1.TXT",
    ]
    .map(ToOwned::to_owned)
    .into();

    bad.push("x".repeat(MAX_NAME_UNITS + 1));
    bad.push("é".repeat(MAX_NAME_UNITS / 2 + 1));

    bad
}

const BAD_FOLDERS: [&str; 6] = ["", "relative", "/a/../b", "/a//b", "/a/", "/nul\0"];

#[test]
fn a_bad_server_folder_is_refused_by_every_command() {
    let (ops, _target, _events) = running();
    let fixture = Fixture::new();
    let site = fixture.site();

    for dir in BAD_FOLDERS {
        let errors = [
            refused(delete(&ops, &fixture.remotes, site, dir, &["a"])),
            rename_item(&fixture.remotes, site, dir, "a", "b")
                .expect_err("refused")
                .code(),
            make(&fixture.remotes, site, dir, "a").expect_err("refused").code(),
        ];

        assert_eq!(errors, [IpcErrorCode::InvalidInput; 3], "{dir:?}");
    }
}

#[test]
fn a_delete_of_no_names_or_names_that_are_not_plain_is_refused() {
    let (ops, _target, _events) = running();
    let fixture = Fixture::new();
    // A site that is not connected: a name is refused before the site is even looked up.
    let site = SiteId(9);
    let long = "x".repeat(70_000);
    let many: Vec<String> = (0..=MAX_NAMES).map(|number| format!("n{number}")).collect();

    for bad in [
        &[][..],
        &[""],
        &["."],
        &[".."],
        &["a/b"],
        &["/etc"],
        &["nul\0"],
        &["ok", ""],
        &[long.as_str()],
    ] {
        let result = delete(&ops, &fixture.remotes, site, "/data", bad);

        assert_eq!(refused(result), IpcErrorCode::InvalidInput, "{:?}", bad.len());
    }

    let result = block_on(ops.remote_delete(&fixture.remotes, site, "/data".to_owned(), many));
    assert_eq!(refused(result), IpcErrorCode::InvalidInput, "more than MAX_NAMES");
}

#[test]
fn a_delete_of_a_name_a_server_on_windows_reads_as_another_item_is_refused_before_anything() {
    let (ops, _target, _events) = running();
    let fixture = Fixture::new();
    // A site that is not connected: the names are refused before the site is looked up, so before a job is queued.
    let site = SiteId(9);

    for bad in [
        "x.",
        "x ",
        "x. .",
        "...",
        " ",
        "a\\b",
        "D:",
        "D:x",
        "a:$DATA",
        "a::$INDEX_ALLOCATION",
    ] {
        for names in [vec![bad], vec!["ok", bad]] {
            let error = delete(&ops, &fixture.remotes, site, "/data", &names).expect_err("refused");

            assert_eq!(error.code(), IpcErrorCode::InvalidInput, "{bad:?}");
            said(&error, &fixture);
        }
    }
}

#[test]
fn a_delete_of_names_that_only_look_like_others_passes_the_syntax_check() {
    let (ops, _target, _events) = running();
    let fixture = Fixture::new();
    // A site that is not connected: what passes the syntax check is refused for the site, not for a name.
    let site = SiteId(9);

    for good in ["12:30.log", "a.b", ".config", "a~1", "LONGNA~1.TXT", "..x", "a b", "1:"] {
        let error = delete(&ops, &fixture.remotes, site, "/data", &[good]).expect_err("no such site");

        assert_ne!(error.code(), IpcErrorCode::InvalidInput, "{good:?}");
    }
}

#[test]
fn a_rename_to_or_from_a_name_that_is_not_a_plain_server_name_is_refused() {
    let fixture = Fixture::new();
    // A site that is not connected: a name is refused before the site is looked up, so before any server call.
    let site = SiteId(9);

    for bad in bad_names() {
        for (from, to) in [(bad.as_str(), "new"), ("old", bad.as_str())] {
            let error = rename_item(&fixture.remotes, site, "/data", from, to).expect_err("refused");

            assert_eq!(error.code(), IpcErrorCode::InvalidInput, "{bad:?}");
            said(&error, &fixture);
        }
    }
}

#[test]
fn a_name_of_exactly_the_longest_length_passes_the_syntax_check() {
    let fixture = Fixture::new();
    let site = fixture.site();
    let longest = "x".repeat(MAX_NAME_UNITS);

    let error = rename_item(&fixture.remotes, site, "/data", &longest, "new").expect_err("no such item");

    assert_ne!(error.code(), IpcErrorCode::InvalidInput);
}

#[test]
fn a_new_folder_path_with_a_bad_part_is_refused() {
    let fixture = Fixture::new();
    let site = SiteId(9);
    let too_deep = vec!["d"; MAX_FOLDER_DEPTH + 1].join("/");
    // `a/b` is one name too many for a rename, but two folders here.
    let mut bad: Vec<String> = bad_names().into_iter().filter(|name| name != "a/b").collect();
    bad.extend(
        [
            "/a",
            "a/",
            "a//b",
            "a/./b",
            "a/../b",
            "a/b\\c",
            "a/D:",
            too_deep.as_str(),
        ]
        .map(ToOwned::to_owned),
    );
    bad.push(format!("a/{}", "x".repeat(MAX_NAME_UNITS + 1)));

    for name in bad {
        let error = make(&fixture.remotes, site, "/data", &name).expect_err("refused");

        assert_eq!(error.code(), IpcErrorCode::InvalidInput, "{name:?}");
        said(&error, &fixture);
    }
}

#[test]
fn without_a_pool_or_a_connected_site_every_command_refuses_with_a_fixed_error() {
    let (ops, _target, _events) = running();
    let fixture = Fixture::new();
    let site = fixture.site();
    block_on(fixture.remotes.disconnect(site)).expect("closed");

    let go = |remotes: &Remotes, site| {
        [
            delete(&ops, remotes, site, "/data", &["a"]).map(|_| ()),
            rename_item(remotes, site, "/data", "a", "b"),
            make(remotes, site, "/data", "a/b").map(|_| ()),
        ]
    };

    for result in go(&fixtures::without_pool(), SiteId(9)) {
        assert_eq!(result.expect_err("refused").code(), IpcErrorCode::Unsupported);
    }
    for site in [SiteId(9), site] {
        for result in go(&fixture.remotes, site) {
            let error = result.expect_err("refused");

            assert_eq!(error.code(), IpcErrorCode::Io);
            assert!(said(&error, &fixture).contains("Cannot reach this server"));
        }
    }
}

#[test]
fn a_third_rename_or_new_folder_is_busy_while_two_are_outstanding() {
    let fixture = Fixture::new();
    let site = fixture.site();
    let first = fixture.remotes.begin_change().expect("first place");
    let _second = fixture.remotes.begin_change().expect("second place");

    let renamed = rename_item(&fixture.remotes, site, "/data", "a", "b").expect_err("busy");
    let made = make(&fixture.remotes, site, "/data", "a").expect_err("busy");
    assert_eq!((renamed.code(), made.code()), (IpcErrorCode::Busy, IpcErrorCode::Busy));

    drop(first);
    let again = rename_item(&fixture.remotes, site, "/data", "a", "b").expect_err("no such item");
    assert_ne!(again.code(), IpcErrorCode::Busy, "a freed place is taken");
}

#[test]
fn a_delete_is_queued_as_a_delete_job_that_names_its_server_and_folder() {
    let (ops, _target, events) = running();
    let fixture = Fixture::new();
    let site = fixture.site();
    fixture.server.put("data/one.txt", b"one");
    fixture.server.put("data/sub/two.txt", b"two");

    let id = delete(&ops, &fixture.remotes, site, "/data", &["one.txt", "sub", "one.txt"]).expect("queued");

    // Waits for the job to end, not for what it does: that is the engine's (see the tests of the core).
    wait_for_end(&events);
    let job = added_job(&events, id);
    assert_eq!(job.kind, OpKind::Delete);
    let remote = job.remote.expect("the job names its server");
    assert_eq!((remote.site, remote.dir.as_str()), (site, "/data"));
}

#[test]
fn the_common_failures_of_a_change_have_a_text_of_their_own_and_the_rest_keep_the_fixed_text() {
    let mapped = |kind, text: &str| server_change_error(&io::Error::new(kind, text.to_owned()));

    let exists = mapped(io::ErrorKind::AlreadyExists, "/secret/path");
    assert_eq!(exists.code(), IpcErrorCode::InvalidInput);
    assert!(format!("{exists:?}").contains("An item with that name already exists."));

    let gone = mapped(io::ErrorKind::NotFound, "/secret/path");
    assert_eq!(gone.code(), IpcErrorCode::NotFound);
    assert!(format!("{gone:?}").contains("This item or its folder no longer exists."));

    let denied = mapped(io::ErrorKind::PermissionDenied, "/secret/path");
    assert_eq!(denied.code(), IpcErrorCode::Io);
    assert!(!format!("{denied:?}").contains("/secret"));

    let lost = mapped(
        io::ErrorKind::TimedOut,
        "The server did not answer: the item may or may not have been renamed",
    );
    assert_eq!(lost.code(), IpcErrorCode::Timeout);
    assert!(format!("{lost:?}").contains("may or may not have been renamed"));

    for (kind, code) in [
        (io::ErrorKind::InvalidInput, IpcErrorCode::InvalidInput),
        (io::ErrorKind::Unsupported, IpcErrorCode::Unsupported),
        (io::ErrorKind::Other, IpcErrorCode::Io),
    ] {
        let error = mapped(kind, "a fixed text");

        assert_eq!(error.code(), code, "{kind:?}");
        assert!(format!("{error:?}").contains("a fixed text"), "{kind:?}");
    }
}

#[test]
fn a_rename_changes_the_name_on_the_server_and_never_replaces() {
    let fixture = Fixture::new();
    let site = fixture.site();
    fixture.server.put("data/old.txt", b"content");
    fixture.server.put("data/taken.txt", b"other");
    let on_server = fixture.server.root.path().join("data");

    rename_item(&fixture.remotes, site, "/data", "old.txt", "new.txt").expect("renamed");

    assert!(!on_server.join("old.txt").exists());
    assert_eq!(std::fs::read(on_server.join("new.txt")).expect("file"), b"content");

    let exists = rename_item(&fixture.remotes, site, "/data", "new.txt", "taken.txt").expect_err("refused");
    assert_eq!(exists.code(), IpcErrorCode::InvalidInput);
    assert!(said(&exists, &fixture).contains("An item with that name already exists."));
    assert_eq!(std::fs::read(on_server.join("taken.txt")).expect("kept"), b"other");
    assert_eq!(std::fs::read(on_server.join("new.txt")).expect("kept"), b"content");
}

#[test]
fn a_rename_of_an_item_that_is_gone_says_so_without_the_path() {
    let fixture = Fixture::new();
    let site = fixture.site();
    fixture.server.put("data/other.txt", b"x");

    let missing_item = rename_item(&fixture.remotes, site, "/data", "gone.txt", "new.txt").expect_err("refused");
    let missing_folder = rename_item(&fixture.remotes, site, "/nowhere", "a", "b").expect_err("refused");

    for error in [missing_item, missing_folder] {
        assert_eq!(error.code(), IpcErrorCode::NotFound);
        assert!(said(&error, &fixture).contains("This item or its folder no longer exists."));
    }
}

#[test]
fn a_new_folder_path_makes_the_folders_one_inside_the_other_and_answers_the_first() {
    let fixture = Fixture::new();
    let site = fixture.site();
    fixture.server.put("data/keep.txt", b"x");
    let on_server = fixture.server.root.path().join("data");

    let first = make(&fixture.remotes, site, "/data", "a/b/c").expect("made");

    assert_eq!(first, "a");
    assert!(on_server.join("a/b/c").is_dir());

    // A folder on the way is used as it is; the last one must be new.
    assert_eq!(make(&fixture.remotes, site, "/data", "a/b/d").expect("made"), "a");
    assert!(on_server.join("a/b/d").is_dir());

    let exists = make(&fixture.remotes, site, "/data", "a/b").expect_err("refused");
    assert_eq!(exists.code(), IpcErrorCode::InvalidInput);
    assert!(said(&exists, &fixture).contains("An item with that name already exists."));

    let gone = make(&fixture.remotes, site, "/nowhere", "x").expect_err("refused");
    assert_eq!(gone.code(), IpcErrorCode::NotFound);
    said(&gone, &fixture);
}
