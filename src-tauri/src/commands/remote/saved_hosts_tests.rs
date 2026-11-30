//! Tests of what `remote_connect_saved` does about a server's host key and about what it cannot connect: a new key is asked
//! about once, a refused or changed one reads no password, and a connection that is open is not signed in to again.

use std::fs;
use std::sync::atomic::Ordering;

use pairpane_core::model::{ConnectOutcome, IpcErrorCode};
use pairpane_remote::test_server::generate_key;
use tauri::async_runtime::block_on;

use super::fixtures::{Answers, Fixture, Kept, PASSWORD, connected_site, key_path, refused, without_pool};
use super::saved::Saved;

#[test]
fn a_new_host_key_is_asked_about_once_across_both_attempts_and_a_refused_one_reads_nothing() {
    let fixture = Fixture::new();
    let kept = Kept::new();
    let site = kept.add_remembered(fixture.input("Work"), PASSWORD);
    let refusing = Answers::new(false);

    let (code, text) = refused(
        kept.connect(&fixture, &site.id, None, false, refusing.clone()),
        &fixture,
        &kept,
    );

    assert_eq!(
        (code, text.as_str()),
        (IpcErrorCode::Forbidden, "the server's host key was not trusted")
    );
    assert!(kept.passwords.calls().is_empty());
    assert_eq!(fixture.server.counts.offered(), Vec::<String>::new());

    let trusting = Answers::new(true);
    let done = kept.outcome(&fixture, &site.id, None, false, trusting.clone());

    assert!(matches!(done.outcome, ConnectOutcome::Connected { .. }), "{done:?}");
    assert_eq!(trusting.asked.load(Ordering::Relaxed), 1);
    assert_eq!(fixture.server.counts.offered(), [PASSWORD]);
}

#[test]
fn a_key_that_changed_is_refused_and_the_saved_password_is_not_read() {
    let fixture = Fixture::new();
    let kept = Kept::new();
    let site = kept.add_remembered(fixture.input("Work"), PASSWORD);
    let other = generate_key().public_key().to_openssh().expect("a key");
    let known = key_path(&fixture).with_file_name("known_hosts");
    let line = format!("[127.0.0.1]:{} {other}\n", fixture.server.addr.port());

    fs::write(&known, &line).expect("an old key");

    let prompt = Answers::new(true);
    let (code, _) = refused(
        kept.connect(&fixture, &site.id, None, false, prompt.clone()),
        &fixture,
        &kept,
    );

    assert_eq!(code, IpcErrorCode::Forbidden);
    assert_eq!(prompt.asked.load(Ordering::Relaxed), 0);
    assert!(kept.passwords.calls().is_empty());
    assert_eq!(fs::read_to_string(&known).expect("file"), line);
}

#[test]
fn a_server_that_is_connected_already_is_not_signed_in_to_again_and_reads_nothing() {
    let fixture = Fixture::new();
    let kept = Kept::new();
    let site = kept.add_remembered(fixture.input("Work"), PASSWORD);
    let open = fixture.site();
    let connections = fixture.server.counts.connections.load(Ordering::Relaxed);

    let done = kept.outcome(&fixture, &site.id, None, false, Answers::new(true));

    assert_eq!(connected_site(&done), open);
    assert!(kept.passwords.calls().is_empty());
    assert_eq!(fixture.server.counts.connections.load(Ordering::Relaxed), connections);
}

#[test]
fn what_cannot_be_connected_is_refused_before_a_server_is_reached() {
    let fixture = Fixture::new();
    let kept = Kept::new();
    let site = kept.add(fixture.input("Work"));
    let not_known = "This saved connection is not known.";

    for (id, code) in [
        ("nothex", IpcErrorCode::InvalidInput),
        ("../x", IpcErrorCode::InvalidInput),
        ("0123456789abcdef0123456789abcdef", IpcErrorCode::NotFound),
    ] {
        assert_eq!(
            refused(
                kept.connect(&fixture, id, None, false, Answers::new(true)),
                &fixture,
                &kept
            ),
            (code, not_known.to_owned()),
            "{id}"
        );
    }

    let none = Saved::new(None, kept.passwords.clone());
    let stopped = block_on(none.connect(&fixture.remotes, site.id.clone(), None, false, Answers::new(true)));

    assert_eq!(stopped.expect_err("refused").code(), IpcErrorCode::Unsupported);

    let nothing = block_on(
        kept.saved
            .connect(&without_pool(), site.id.clone(), None, false, Answers::new(true)),
    );

    assert_eq!(nothing.expect_err("refused").code(), IpcErrorCode::Unsupported);
    assert_eq!(fixture.server.counts.connections.load(Ordering::Relaxed), 0);
    assert!(kept.passwords.calls().is_empty());
}

#[test]
fn a_file_that_cannot_be_used_refuses_a_saved_connection_but_a_plain_connect_works() {
    let fixture = Fixture::new();
    let kept = Kept::new();
    let site = kept.add(fixture.input("Work"));
    let damaged = b"not json".to_vec();

    fs::write(kept.file(), &damaged).expect("damaged");

    let (code, text) = refused(
        kept.connect(&fixture, &site.id, None, false, Answers::new(true)),
        &fixture,
        &kept,
    );

    assert_eq!(code, IpcErrorCode::Io);
    assert!(text.contains("damaged"), "{text}");
    assert_eq!(fs::read(kept.file()).expect("file"), damaged);
    // The plain connect does not read the file.
    fixture.site();
}
