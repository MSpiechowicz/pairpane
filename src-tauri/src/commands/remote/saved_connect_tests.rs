//! Tests of `remote_connect_saved` against a server in this process, with the keychain in memory: when a typed password is
//! kept or dropped, and when the saved one is offered (once, and only as a password). No password is ever in the file, an
//! answer or an error.

use std::sync::atomic::Ordering;

use pairpane_core::model::{ConnectOutcome, SecretKind};
use pairpane_remote::test_server::{Settings, generate_key, write_key};
use tauri::async_runtime::block_on;

use super::fixtures::{Answers, Fixture, Kept, PASSWORD, connected_site, key_path, site_of};

const SAVED: &str = "The password was saved in the system keychain.";
const REMOVED: &str = "The saved password was removed from the system keychain.";

#[test]
fn a_typed_password_that_signed_in_is_kept_in_the_keychain_when_asked_and_in_no_file() {
    let fixture = Fixture::new();
    let kept = Kept::new();
    let site = kept.add(fixture.input("Work"));
    let prompt = Answers::new(true);

    let first = kept.outcome(&fixture, &site.id, None, false, prompt.clone());
    let typed = Some((SecretKind::Password, PASSWORD));
    let done = kept.outcome(&fixture, &site.id, typed, true, prompt.clone());

    assert!(
        matches!(first.outcome, ConnectOutcome::SecretNeeded { wrong: false, .. }),
        "{first:?}"
    );
    assert_eq!(done.note.as_deref(), Some(SAVED));
    assert!(site_of(&done).has_password);
    assert!(kept.book().get(&site.id).expect("record").has_password);
    assert_eq!(kept.passwords.stored(&site).as_deref(), Some(PASSWORD));
    assert_eq!(kept.passwords.calls(), ["set"]);
    assert_eq!(prompt.asked.load(Ordering::Relaxed), 1);
}

#[test]
fn a_saved_password_is_offered_once_as_a_password_when_the_server_asks_and_not_asked_for_again() {
    let fixture = Fixture::new();
    let kept = Kept::new();
    let site = kept.add(fixture.input("Work"));
    let prompt = Answers::new(true);
    let typed = Some((SecretKind::Password, PASSWORD));

    let done = kept.outcome(&fixture, &site.id, typed, true, prompt.clone());

    block_on(fixture.remotes.disconnect(connected_site(&done))).expect("closed");

    let again = kept.outcome(&fixture, &site.id, None, false, prompt.clone());

    assert!(matches!(again.outcome, ConnectOutcome::Connected { .. }), "{again:?}");
    assert_eq!(again.note, None);
    assert_eq!(fixture.server.counts.offered(), [PASSWORD, PASSWORD]);
    assert_eq!(kept.passwords.calls(), ["set", "get"]);
    assert_eq!(prompt.asked.load(Ordering::Relaxed), 1, "the key is known now");
}

#[test]
fn a_typed_password_is_dropped_from_the_keychain_when_not_asked_to_keep_it_and_replaced_when_it_is() {
    let fixture = Fixture::new();
    let kept = Kept::new();
    let site = kept.add_remembered(fixture.input("Work"), "an old password");
    let typed = Some((SecretKind::Password, PASSWORD));

    let replaced = kept.outcome(&fixture, &site.id, typed, true, Answers::new(true));

    assert_eq!(replaced.note.as_deref(), Some(SAVED));
    assert_eq!(kept.passwords.stored(&site).as_deref(), Some(PASSWORD));

    block_on(fixture.remotes.disconnect(connected_site(&replaced))).expect("closed");

    let dropped = kept.outcome(&fixture, &site.id, typed, false, Answers::new(true));

    assert_eq!(dropped.note.as_deref(), Some(REMOVED));
    assert!(!site_of(&dropped).has_password);
    assert!(!kept.book().get(&site.id).expect("record").has_password);
    assert_eq!(kept.passwords.stored(&site), None);
    assert_eq!(kept.passwords.calls(), ["set", "delete"]);
}

#[test]
fn nothing_is_kept_for_a_passphrase_and_the_keychain_is_not_read_for_it() {
    let key = generate_key();
    let fixture = Fixture::with(Settings {
        password: None,
        authorized_key: Some(key.public_key().clone()),
        ..Settings::default()
    });
    let kept = Kept::new();
    let site = kept.add_remembered(fixture.input("Work"), "a saved password");

    write_key(&key, Some(PASSWORD), &key_path(&fixture));

    let typed = Some((SecretKind::Passphrase, PASSWORD));
    let first = kept.outcome(&fixture, &site.id, None, false, Answers::new(true));

    // A locked key and no way in with a password: the saved one is not looked for.
    assert!(matches!(
        first.outcome,
        ConnectOutcome::SecretNeeded {
            secret: SecretKind::Passphrase,
            ..
        }
    ));
    assert!(kept.passwords.calls().is_empty());
    assert_eq!(fixture.server.counts.offered(), Vec::<String>::new());

    let done = kept.outcome(&fixture, &site.id, typed, true, Answers::new(true));

    assert_eq!(done.note, None);
    assert!(kept.passwords.calls().is_empty());
    assert!(matches!(done.outcome, ConnectOutcome::Connected { .. }), "{done:?}");
    assert_eq!(kept.passwords.stored(&site).as_deref(), Some("a saved password"));
}

#[test]
fn a_locked_key_and_a_password_method_gets_the_saved_password_as_a_password_only() {
    let key = generate_key();
    let fixture = Fixture::with(Settings {
        authorized_key: Some(key.public_key().clone()),
        ..Settings::default()
    });
    let kept = Kept::new();
    let site = kept.add_remembered(fixture.input("Work"), PASSWORD);

    // The key's passphrase is the saved text: were it tried on the key, the key would sign in and no password be offered.
    write_key(&key, Some(PASSWORD), &key_path(&fixture));

    let done = kept.outcome(&fixture, &site.id, None, false, Answers::new(true));

    assert!(matches!(done.outcome, ConnectOutcome::Connected { .. }), "{done:?}");
    assert_eq!(fixture.server.counts.offered(), [PASSWORD]);
    assert_eq!(kept.passwords.calls(), ["get"]);
}

#[test]
fn a_saved_password_the_server_does_not_accept_is_asked_for_again_as_wrong_and_stays_saved() {
    let fixture = Fixture::new();
    let kept = Kept::new();
    let site = kept.add_remembered(fixture.input("Work"), "an old password");

    let wrong = kept.outcome(&fixture, &site.id, None, false, Answers::new(true));

    assert_eq!(
        wrong.outcome,
        ConnectOutcome::SecretNeeded {
            secret: SecretKind::Password,
            wrong: true,
            other: None,
            reason: None,
        }
    );
    assert!(site_of(&wrong).has_password);
    assert_eq!(kept.passwords.stored(&site).as_deref(), Some("an old password"));
    assert_eq!(kept.passwords.calls(), ["get"]);
    assert_eq!(fixture.server.counts.offered(), ["an old password"]);
}
