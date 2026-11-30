//! Tests of what the keychain cannot do for `remote_connect_saved` (no keychain, one that fails, a password that is gone or
//! too long) and of a connection that changes while the user is asked: a note, and never a failed connect.

use std::fs;
use std::sync::Arc;

use pairpane_core::model::{ConnectOutcome, SavedSite, SecretKind};
use pairpane_remote::MemoryMode;
use pairpane_remote::test_server::Settings;
use tauri::async_runtime::block_on;

use super::fixtures::{Answers, Changes, Fixture, Kept, PASSWORD, site_of};

const NO_KEYCHAIN: &str = "There is no system keychain, so the password was not saved.";
const NOT_STORED: &str = "The password could not be saved in the system keychain; unlock it and try again.";
const NOT_READ: &str = "The saved password could not be read from the system keychain; unlock it and try again.";
const GONE: &str = "The saved password is no longer in the system keychain.";
const TOO_LONG: &str = "The password is too long to keep in the system keychain.";
const CHANGED: &str = "The saved connection changed while connecting, so the password was not saved.";

#[test]
fn without_a_keychain_the_connect_works_and_says_the_password_was_not_saved() {
    let fixture = Fixture::new();
    let kept = Kept::new();
    let site = kept.add(fixture.input("Work"));

    kept.passwords.set_mode(MemoryMode::Unavailable);

    assert!(!block_on(kept.saved.list()).expect("listed").keychain);

    let done = kept.signed_in(&fixture, &site.id, PASSWORD);
    assert_eq!(done.note.as_deref(), Some(NO_KEYCHAIN));
    assert!(!site_of(&done).has_password);
    assert_eq!(kept.passwords.stored(&site), None);

    let left: Vec<_> = fs::read_dir(kept.config.path()).expect("folder").collect();

    assert_eq!(left.len(), 1, "only sites.json is in the settings folder");
}

#[test]
fn a_keychain_that_fails_is_a_note_and_never_a_failed_connect() {
    let fixture = Fixture::new();
    let kept = Kept::new();
    let site = kept.add(fixture.input("Work"));
    let remembered = kept.add_remembered(
        pairpane_core::model::SavedSiteInput {
            name: "Other".to_owned(),
            host: "localhost".to_owned(),
            ..fixture.input("Other")
        },
        PASSWORD,
    );

    kept.passwords.set_mode(MemoryMode::Failing);

    let done = kept.signed_in(&fixture, &site.id, PASSWORD);
    assert_eq!(done.note.as_deref(), Some(NOT_STORED));
    assert!(!site_of(&done).has_password);

    // Reading it fails: the first question is asked, with a note, and the record still says it has a password.
    let read = kept.outcome(&fixture, &remembered.id, None, false, Answers::new(true));

    assert!(
        matches!(read.outcome, ConnectOutcome::SecretNeeded { wrong: false, .. }),
        "{read:?}"
    );
    assert_eq!(read.note.as_deref(), Some(NOT_READ));
    assert!(site_of(&read).has_password);
}

#[test]
fn a_saved_password_that_is_gone_from_the_keychain_is_asked_for_and_the_record_stops_saying_so() {
    let fixture = Fixture::new();
    let kept = Kept::new();
    let site = kept.add(fixture.input("Work"));

    kept.book()
        .put(SavedSite {
            has_password: true,
            ..site.clone()
        })
        .expect("flagged");

    let asked = kept.outcome(&fixture, &site.id, None, false, Answers::new(true));

    assert!(
        matches!(asked.outcome, ConnectOutcome::SecretNeeded { wrong: false, .. }),
        "{asked:?}"
    );
    assert_eq!(asked.note.as_deref(), Some(GONE));
    assert!(!site_of(&asked).has_password);
    assert!(!kept.book().get(&site.id).expect("record").has_password);
    assert_eq!(kept.passwords.calls(), ["get"]);
}

#[test]
fn a_connection_that_changed_or_went_while_connecting_does_not_keep_the_password() {
    for forget in [false, true] {
        let fixture = Fixture::new();
        let kept = Kept::new();
        let site = kept.add(fixture.input("Work"));
        let typed = Some((SecretKind::Password, PASSWORD));
        let prompt = Arc::new(Changes {
            book: kept.book(),
            id: site.id.clone(),
            forget,
        });

        let done = kept.outcome(&fixture, &site.id, typed, true, prompt);

        assert!(matches!(done.outcome, ConnectOutcome::Connected { .. }), "{done:?}");
        assert_eq!(done.note.as_deref(), Some(CHANGED), "{forget}");
        assert!(kept.passwords.calls().is_empty());
        assert_eq!(kept.passwords.stored(&site), None);
        assert_eq!(kept.book().get(&site.id).is_ok(), !forget);
    }
}

#[test]
fn a_password_over_a_kilobyte_is_not_kept() {
    let long = "p".repeat(1025);
    let fixture = Fixture::with(Settings {
        password: Some(long.clone()),
        ..Settings::default()
    });
    let kept = Kept::new();
    let site = kept.add(fixture.input("Work"));

    let done = kept.signed_in(&fixture, &site.id, &long);
    assert_eq!(done.note.as_deref(), Some(TOO_LONG));
    assert!(kept.passwords.calls().is_empty());
    assert!(!site_of(&done).has_password);
}
