//! `Pool::connect_saved`: a saved password is read only when the server asks for a password, and is sent as a password
//! and as nothing else.

use std::fs;
use std::io::{self, ErrorKind};
use std::sync::atomic::{AtomicUsize, Ordering};

use pairpane_core::archive::Password;
use pairpane_core::model::{ConnectOutcome, ConnectTarget, SecretKind};
use pretty_assertions::assert_eq;

use super::{Harness, Prompt, assert_fixed, key_only, needed};
use crate::known_hosts::{KnownHosts, Name, Verdict};
use crate::test_server::{Settings, generate_key, write_key};

const PASSWORD: &str = "correct horse";

/// Connects as a saved connection whose password is `saved` (`None`: none is kept) and says how often it was asked for.
fn saved(h: &Harness, target: &ConnectTarget, saved: Option<&str>) -> (io::Result<ConnectOutcome>, usize) {
    let calls = AtomicUsize::new(0);
    let result = h.pool.connect_saved(
        target,
        None,
        || {
            calls.fetch_add(1, Ordering::SeqCst);

            saved.map(|text| Password::new(text.to_owned()))
        },
        h.prompt.clone(),
    );

    (result, calls.into_inner())
}

fn connected(outcome: &io::Result<ConnectOutcome>) -> bool {
    matches!(outcome, Ok(ConnectOutcome::Connected { .. }))
}

/// The connect worked, with the saved password asked for once and the server offered it once, as a password.
fn assert_sent_once(h: &Harness, (outcome, asked): &(io::Result<ConnectOutcome>, usize)) {
    assert!(connected(outcome), "{outcome:?}");
    assert_eq!(*asked, 1);
    assert_eq!(h.server.counts.offered(), [PASSWORD]);
}

/// The connect was refused for the host key, before the saved password was looked for or any sign-in was tried.
fn assert_refused_early(h: &Harness, (outcome, asked): (io::Result<ConnectOutcome>, usize)) {
    let error = outcome.expect_err("refused");

    assert_eq!(error.kind(), ErrorKind::PermissionDenied);
    assert_fixed(&error, h.server.addr);
    assert_eq!(asked, 0);
    assert_eq!(h.server.counts.offered(), Vec::<String>::new());
}

#[test]
fn the_saved_password_is_sent_once_when_the_server_asks_for_a_password() {
    let h = Harness::new(Settings::default());

    h.trust();

    let result = saved(&h, &h.target(), Some(PASSWORD));

    assert_sent_once(&h, &result);
    assert_eq!(h.prompt.times(), 0);
    assert!(!format!("{:?}", result.0).contains(PASSWORD));
}

#[test]
fn a_saved_password_that_is_not_accepted_is_asked_for_again_as_wrong() {
    let h = Harness::new(Settings::default());

    h.trust();

    let (outcome, asked) = saved(&h, &h.target(), Some("an old password"));

    assert_eq!(outcome.expect("answered"), needed(SecretKind::Password, true, None));
    assert_eq!(asked, 1);
    assert_eq!(h.server.counts.offered(), ["an old password"]);

    // The user types the right one for the question that was left.
    assert!(matches!(
        h.connect(Some(PASSWORD)).expect("answered"),
        ConnectOutcome::Connected { .. }
    ));
}

#[test]
fn no_saved_password_leaves_the_first_question() {
    let h = Harness::new(Settings::default());

    h.trust();

    let (outcome, asked) = saved(&h, &h.target(), None);

    assert_eq!(outcome.expect("answered"), needed(SecretKind::Password, false, None));
    assert_eq!(asked, 1);
    assert_eq!(h.server.counts.offered(), Vec::<String>::new());
}

#[test]
fn a_server_that_takes_a_key_does_not_need_the_saved_password() {
    let key = generate_key();
    let h = Harness::new(key_only(&key));

    h.trust();
    write_key(&key, None, &h.ssh("id_ed25519"));

    let (outcome, asked) = saved(&h, &h.target(), Some(PASSWORD));

    assert!(connected(&outcome), "{outcome:?}");
    assert_eq!(asked, 0);
    assert_eq!(h.server.counts.offered(), Vec::<String>::new());
}

#[test]
fn a_locked_key_and_no_password_method_asks_for_the_passphrase_and_reads_nothing() {
    let key = generate_key();
    let h = Harness::new(key_only(&key));

    h.trust();
    write_key(&key, Some(PASSWORD), &h.ssh("id_ed25519"));

    let (outcome, asked) = saved(&h, &h.target(), Some(PASSWORD));

    assert_eq!(outcome.expect("answered"), needed(SecretKind::Passphrase, false, None));
    assert_eq!(asked, 0);
    assert_eq!(h.server.counts.offered(), Vec::<String>::new());
}

#[test]
fn a_locked_key_and_a_password_method_gets_the_saved_password_as_a_password_only() {
    let key = generate_key();
    let h = Harness::new(Settings {
        authorized_key: Some(key.public_key().clone()),
        ..Settings::default()
    });

    h.trust();

    // The key's passphrase is the saved text: were it tried on the key file, the key would sign in, and the server would
    // never be offered a password.
    write_key(&key, Some(PASSWORD), &h.ssh("id_ed25519"));

    assert_sent_once(&h, &saved(&h, &h.target(), Some(PASSWORD)));
}

#[test]
fn a_server_that_is_connected_already_is_not_signed_in_to_again() {
    let h = Harness::new(Settings::default());
    let site = h.site(Some(PASSWORD));
    let connections = h.server.counts.connections.load(Ordering::SeqCst);
    let (outcome, asked) = saved(&h, &h.target(), Some(PASSWORD));

    match outcome.expect("connected") {
        ConnectOutcome::Connected { site: again, .. } => assert_eq!(again, site),
        other => panic!("expected the same site, got {other:?}"),
    }

    assert_eq!(asked, 0);
    assert_eq!(h.server.counts.offered(), [PASSWORD]);
    assert_eq!(h.server.counts.connections.load(Ordering::SeqCst), connections);
}

#[test]
fn the_pool_says_whether_a_target_is_connected_the_way_a_connect_would_find_it() {
    let h = Harness::new(Settings::default());
    let target = h.target();
    let other_port = ConnectTarget {
        port: target.port.map(|port| port.wrapping_add(1)),
        ..target.clone()
    };

    assert!(!h.pool.is_connected(&target));

    let site = h.site(Some(PASSWORD));

    assert!(h.pool.is_connected(&target));
    assert!(!h.pool.is_connected(&other_port));
    assert!(!h.pool.is_connected(&ConnectTarget {
        host: String::new(),
        ..target.clone()
    }));

    h.pool.disconnect(site);
    assert!(!h.pool.is_connected(&target));
}

#[test]
fn a_new_host_key_is_asked_about_once_across_both_attempts() {
    let h = Harness::new(Settings::default());
    let (outcome, asked) = saved(&h, &h.target(), Some(PASSWORD));

    assert!(connected(&outcome), "{outcome:?}");
    assert_eq!(asked, 1);
    assert_eq!(h.prompt.times(), 1);
    assert!(
        h.prompt.asked.lock().expect("asked")[0]
            .fingerprint
            .starts_with("SHA256:")
    );
    assert_eq!(fs::read_to_string(h.known_hosts()).expect("trusted").lines().count(), 1);
}

#[test]
fn a_new_host_key_that_is_refused_ends_it_before_the_password_is_looked_for() {
    let mut h = Harness::new(Settings::default());

    h.prompt = Prompt::new(false);

    assert_refused_early(&h, saved(&h, &h.target(), Some(PASSWORD)));
    assert_eq!(h.prompt.times(), 1);
    assert!(!h.known_hosts().exists());
}

#[test]
fn a_changed_host_key_is_refused_and_the_saved_password_is_never_looked_for() {
    let h = Harness::new(Settings::default());
    let other = generate_key();
    let key = other.public_key();

    crate::known_hosts::append(
        &h.known_hosts(),
        &Name::of("127.0.0.1", h.server.addr.port()).expect("a valid host"),
        key.algorithm().as_str(),
        &key.to_bytes().expect("key bytes"),
        false,
    )
    .expect("an old key");

    let old = fs::read_to_string(h.known_hosts()).expect("file");
    assert_refused_early(&h, saved(&h, &h.target(), Some(PASSWORD)));
    assert_eq!(h.prompt.times(), 0);
    assert_eq!(fs::read_to_string(h.known_hosts()).expect("file"), old);
    assert_eq!(
        KnownHosts::load(&h.known_hosts()).expect("readable").check(
            &Name::of("127.0.0.1", h.server.addr.port()).expect("a valid host"),
            h.server.host_key.algorithm().as_str(),
            &h.server.host_key.to_bytes().expect("key bytes"),
        ),
        Verdict::Changed { line: 1 }
    );
}
