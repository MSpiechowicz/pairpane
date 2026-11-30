//! Tests of the saved connections' commands: saving, editing and forgetting, with the keychain in memory (its calls are
//! written down, so the order is seen) and the file in a temporary folder. Connecting one is `saved_connect_tests.rs`.

use std::fs;

use pairpane_core::model::{IpcErrorCode, SavedSite, SavedSiteInput};
use pairpane_remote::{MAX_SAVED, MemoryMode, valid_site_id};
use tauri::async_runtime::block_on;

use super::fixtures::{Kept, plain, refusal};
use crate::error::CommandResult;

const NOT_KNOWN: &str = "This saved connection is not known.";
const NOT_CHANGED: &str =
    "The saved password could not be removed from the system keychain, so the connection was not changed.";
const NOT_FORGOTTEN: &str =
    "The saved password could not be removed from the system keychain, so the connection was not forgotten.";

/// The input that edits `site` without changing anything.
fn editing(site: &SavedSite) -> SavedSiteInput {
    let mut input = plain(&site.name);

    input.id = Some(site.id.clone());
    input.host.clone_from(&site.host);
    input.port = site.port;
    input.user.clone_from(&site.user);
    input.key_file.clone_from(&site.key_file);
    input.path.clone_from(&site.path);

    input
}

/// What a test does to a valid input to make it not valid.
type Spoil = fn(&mut SavedSiteInput);

fn names(kept: &Kept) -> Vec<String> {
    let listed = block_on(kept.saved.list()).expect("listed");

    assert_eq!(listed.problem, None);

    listed.sites.into_iter().map(|site| site.name).collect()
}

#[test]
fn the_service_of_the_passwords_is_the_one_of_the_device_key() {
    assert_eq!(
        pairpane_remote::KEYCHAIN_SERVICE,
        pairpane_link::identity::KEYCHAIN_SERVICE
    );
}

#[test]
fn a_new_connection_is_saved_as_normalized_and_listed_by_name() {
    let kept = Kept::new();
    let mut input = plain("  Work  ");

    input.host = " files.example ".to_owned();
    input.user = Some("  ".to_owned());
    input.path = Some(" ".to_owned());

    let work = kept.add(input);

    kept.add(plain("beta"));
    kept.add(plain("Alpha"));

    assert!(valid_site_id(&work.id), "{}", work.id);
    assert_eq!(
        (
            work.name.as_str(),
            work.host.as_str(),
            work.user,
            work.path,
            work.has_password
        ),
        ("Work", "files.example", None, None, false)
    );
    assert_eq!(names(&kept), ["Alpha", "beta", "Work"]);

    let file: serde_json::Value = serde_json::from_slice(&fs::read(kept.file()).expect("file")).expect("json");

    assert_eq!(file["version"], 1);
    assert_eq!(file["sites"].as_array().expect("sites").len(), 3);
    assert_eq!(file["sites"][2]["hasPassword"], false);

    let left: Vec<_> = fs::read_dir(kept.config.path())
        .expect("folder")
        .map(|entry| entry.expect("entry").file_name())
        .collect();

    assert_eq!(left, ["sites.json"], "no temporary file is left");
    assert!(kept.passwords.calls().is_empty());
    assert!(block_on(kept.saved.list()).expect("listed").keychain);
}

#[cfg(unix)]
#[test]
fn the_file_is_private_to_the_user() {
    use std::os::unix::fs::PermissionsExt;

    let kept = Kept::new();

    kept.add(plain("Work"));

    assert_eq!(
        fs::metadata(kept.file()).expect("file").permissions().mode() & 0o777,
        0o600
    );
}

#[test]
fn what_is_not_valid_is_refused_with_its_text_before_anything_is_read_or_written() {
    let kept = Kept::new();
    let table: [(Spoil, &str); 13] = [
        (|i| i.name = String::new(), "Enter a name for the connection."),
        (|i| i.name = "   ".to_owned(), "Enter a name for the connection."),
        (|i| i.name = "x".repeat(101), "The name is longer than 100 characters."),
        (
            |i| i.name = "a\nb".to_owned(),
            "The name has characters that cannot be shown.",
        ),
        (
            |i| i.name = "a\u{200b}b".to_owned(),
            "The name has characters that cannot be shown.",
        ),
        (|i| i.host = "two words".to_owned(), "the host name is not valid"),
        (|i| i.host = "-F/etc/passwd".to_owned(), "the host name is not valid"),
        (|i| i.port = Some(0), "the port is not valid"),
        (|i| i.user = Some("two words".to_owned()), "the user name is not valid"),
        (
            |i| i.key_file = Some("id\trsa".to_owned()),
            "The key file path is not valid.",
        ),
        (
            |i| i.key_file = Some("/k".repeat(600)),
            "The key file path is not valid.",
        ),
        (
            |i| i.path = Some("srv/files".to_owned()),
            "The start folder must be an absolute path on the server.",
        ),
        (
            |i| i.path = Some(format!("/{}", "p".repeat(1024))),
            "The start folder must be an absolute path on the server.",
        ),
    ];

    for (spoil, text) in table {
        let mut input = plain("Work");

        spoil(&mut input);

        assert_eq!(
            refusal(block_on(kept.saved.save(input)), &kept),
            (IpcErrorCode::InvalidInput, text.to_owned())
        );
    }

    assert!(!kept.file().exists());
    assert!(kept.passwords.calls().is_empty());
}

#[test]
fn an_id_that_is_not_one_is_refused_and_one_that_is_not_saved_is_not_known() {
    let kept = Kept::new();
    let known = kept.add(plain("Work"));
    let before = fs::read(kept.file()).expect("file");

    for bad in ["", "nothex", "../etc", &known.id.to_uppercase(), &known.id[1..]] {
        let edit = SavedSiteInput {
            id: Some(bad.to_owned()),
            ..plain("Other")
        };

        assert_eq!(
            refusal(block_on(kept.saved.save(edit)), &kept),
            (IpcErrorCode::InvalidInput, NOT_KNOWN.to_owned()),
            "{bad:?}"
        );
        assert_eq!(
            refusal(block_on(kept.saved.forget(bad.to_owned())), &kept),
            (IpcErrorCode::InvalidInput, NOT_KNOWN.to_owned()),
            "{bad:?}"
        );
    }

    let unknown = "0123456789abcdef0123456789abcdef";
    let edit = SavedSiteInput {
        id: Some(unknown.to_owned()),
        ..plain("Other")
    };

    assert_eq!(
        refusal(block_on(kept.saved.save(edit)), &kept),
        (IpcErrorCode::NotFound, NOT_KNOWN.to_owned())
    );
    assert_eq!(
        refusal(block_on(kept.saved.forget(unknown.to_owned())), &kept),
        (IpcErrorCode::NotFound, NOT_KNOWN.to_owned())
    );
    assert_eq!(fs::read(kept.file()).expect("file"), before);
    assert!(kept.passwords.calls().is_empty());
}

#[test]
fn a_name_that_another_has_is_refused_ignoring_case_and_so_is_a_two_hundred_and_first_connection() {
    let kept = Kept::new();
    let first = kept.add(plain("Work"));

    assert_eq!(
        refusal(block_on(kept.saved.save(plain(" WORK "))), &kept),
        (
            IpcErrorCode::InvalidInput,
            "A saved connection with this name exists already.".to_owned()
        )
    );

    // The connection's own name is no other's.
    block_on(kept.saved.save(SavedSiteInput {
        name: "WORK".to_owned(),
        ..editing(&first)
    }))
    .expect("renamed");

    for number in 1..MAX_SAVED {
        kept.add(plain(&format!("c{number}")));
    }

    assert_eq!(
        refusal(block_on(kept.saved.save(plain("one more"))), &kept),
        (
            IpcErrorCode::InvalidInput,
            "There are 200 saved connections; forget one first.".to_owned()
        )
    );
    assert_eq!(names(&kept).len(), MAX_SAVED);
}

#[test]
fn connections_that_would_not_fit_in_their_file_are_refused() {
    let kept = Kept::new();
    let mut saved = 0;

    let refused = loop {
        let mut input = plain(&format!("c{saved}"));

        input.path = Some(format!("/{}", "p".repeat(1000)));

        match block_on(kept.saved.save(input)) {
            Ok(_) => saved += 1,
            Err(error) => break error,
        }

        assert!(saved < MAX_SAVED, "the file has no limit");
    };

    assert_eq!(refused.code(), IpcErrorCode::InvalidInput);
    assert!(saved > 20, "{saved}");
    assert_eq!(names(&kept).len(), saved);
    assert!(fs::metadata(kept.file()).expect("file").len() <= 64 * 1024);
}

/// A remembered connection and the edit that changes `change` of it.
fn edited(kept: &Kept, change: impl FnOnce(&mut SavedSiteInput)) -> (SavedSite, CommandResult<SavedSite>) {
    let site = kept.add_remembered(plain("Work"), "secret one");
    let mut input = editing(&site);

    change(&mut input);

    (site, block_on(kept.saved.save(input)))
}

#[test]
fn an_edit_that_leaves_the_server_alone_keeps_the_password_and_never_calls_the_keychain() {
    let changes: [Spoil; 5] = [
        |i| i.name = "Renamed".to_owned(),
        |i| i.key_file = Some("/keys/id_work".to_owned()),
        |i| i.path = Some("/srv/files".to_owned()),
        |i| i.host = "FILES.Example".to_owned(),
        |i| i.keep_password = true,
    ];

    for change in changes {
        let kept = Kept::new();
        let (site, result) = edited(&kept, change);
        let saved = result.expect("saved");

        assert_eq!((saved.id.as_str(), saved.has_password), (site.id.as_str(), true));
        assert_eq!(kept.passwords.stored(&site).as_deref(), Some("secret one"));
        assert!(kept.passwords.calls().is_empty());
        assert_eq!(kept.book().get(&site.id).expect("record"), saved);
    }
}

#[test]
fn a_changed_server_or_a_password_not_kept_removes_the_password_before_the_record_is_written() {
    let changes: [Spoil; 4] = [
        |i| i.host = "other.example".to_owned(),
        |i| i.port = Some(2223),
        |i| i.user = Some("you".to_owned()),
        |i| i.keep_password = false,
    ];

    for change in changes {
        let kept = Kept::new();
        let (site, result) = edited(&kept, change);
        let saved = result.expect("saved");

        assert!(!saved.has_password);
        assert_eq!(kept.passwords.stored(&site), None);
        assert_eq!(kept.passwords.calls(), ["delete"]);
        assert!(!kept.book().get(&site.id).expect("record").has_password);
    }
}

#[test]
fn an_edit_that_cannot_remove_the_password_is_refused_and_changes_nothing() {
    for mode in [MemoryMode::Failing, MemoryMode::Unavailable] {
        let kept = Kept::new();
        let site = kept.add_remembered(plain("Work"), "secret one");
        let before = fs::read(kept.file()).expect("file");
        let mut input = editing(&site);

        input.host = "other.example".to_owned();
        kept.passwords.set_mode(mode);

        assert_eq!(
            refusal(block_on(kept.saved.save(input)), &kept),
            (IpcErrorCode::Io, NOT_CHANGED.to_owned()),
            "{mode:?}"
        );
        assert_eq!(fs::read(kept.file()).expect("file"), before);
        assert_eq!(kept.passwords.stored(&site).as_deref(), Some("secret one"));
    }
}

#[test]
fn an_edit_the_book_would_refuse_is_refused_before_the_password_goes_and_changes_nothing() {
    let kept = Kept::new();

    kept.add(plain("Other"));

    let site = kept.add_remembered(plain("Work"), "secret one");
    let before = fs::read(kept.file()).expect("file");
    let mut input = editing(&site);

    input.name = "other".to_owned();
    input.host = "other.example".to_owned();

    // The name is taken: the edit is refused before the keychain is asked, so record and password stay.
    assert_eq!(
        refusal(block_on(kept.saved.save(input)), &kept).0,
        IpcErrorCode::InvalidInput
    );
    assert!(kept.book().get(&site.id).expect("record").has_password);
    assert_eq!(kept.passwords.stored(&site).as_deref(), Some("secret one"));
    assert!(kept.passwords.calls().is_empty());
    assert_eq!(fs::read(kept.file()).expect("file"), before);
}

#[test]
fn forgetting_removes_the_password_first_and_then_the_record() {
    let kept = Kept::new();
    let site = kept.add_remembered(plain("Work"), "secret one");

    kept.add(plain("Other"));
    block_on(kept.saved.forget(site.id.clone())).expect("forgotten");

    assert_eq!(kept.passwords.calls(), ["delete"]);
    assert_eq!(kept.passwords.stored(&site), None);
    assert_eq!(names(&kept), ["Other"]);
}

#[test]
fn a_password_that_cannot_be_removed_keeps_the_connection() {
    for mode in [MemoryMode::Failing, MemoryMode::Unavailable] {
        let kept = Kept::new();
        let site = kept.add_remembered(plain("Work"), "secret one");

        kept.passwords.set_mode(mode);

        assert_eq!(
            refusal(block_on(kept.saved.forget(site.id.clone())), &kept),
            (IpcErrorCode::Io, NOT_FORGOTTEN.to_owned()),
            "{mode:?}"
        );
        assert_eq!(names(&kept), ["Work"]);
        assert_eq!(kept.passwords.stored(&site).as_deref(), Some("secret one"));
    }
}

#[test]
fn a_connection_with_no_password_is_forgotten_whatever_the_keychain_does() {
    for mode in [MemoryMode::Failing, MemoryMode::Unavailable] {
        let kept = Kept::new();
        let site = kept.add(plain("Work"));

        kept.passwords.set_mode(mode);
        block_on(kept.saved.forget(site.id)).expect("forgotten");

        assert!(names(&kept).is_empty(), "{mode:?}");
    }
}

#[test]
fn an_edit_to_another_server_removes_a_password_left_behind_for_the_old_one_that_the_record_did_not_claim() {
    let kept = Kept::new();
    let site = kept.add(plain("Work"));
    kept.passwords.seed(&site, "left by a crash");

    let mut input = editing(&site);
    input.host = "other.example".to_owned();
    let saved = block_on(kept.saved.save(input)).expect("saved");

    assert!(!saved.has_password);
    assert_eq!(
        kept.passwords.stored(&site),
        None,
        "the orphan of the old server is gone"
    );
    assert_eq!(kept.passwords.calls(), ["delete"]);
}
