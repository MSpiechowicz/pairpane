//! Signing in to FTP and FTPS: the question for the password, sharing a site, and the checks of what is asked for.

use std::io::ErrorKind;
use std::sync::atomic::AtomicBool;

use pairpane_core::model::{ConnectOutcome, RemoteProtocol, SecretKind};
use pretty_assertions::assert_eq;

use super::{Ftp, PASSWORD, USER};
use crate::tests::{needed, path};

fn connected(outcome: ConnectOutcome) -> (pairpane_core::model::SiteId, String, String) {
    match outcome {
        ConnectOutcome::Connected { site, label, home } => (site, label, home),
        other => panic!("expected a connection, got {other:?}"),
    }
}

#[test]
fn the_password_is_asked_for_and_asked_again_when_wrong() {
    let ftp = Ftp::offered();

    assert_eq!(
        ftp.connect(RemoteProtocol::Ftps, None).expect("answered"),
        needed(SecretKind::Password, false, None)
    );
    assert_eq!(
        ftp.server.password_attempts(),
        0,
        "no password is sent before one is asked for"
    );
    assert_eq!(
        ftp.connect(RemoteProtocol::Ftps, Some("not it")).expect("answered"),
        needed(SecretKind::Password, true, None)
    );

    let (site, label, home) = connected(ftp.connect(RemoteProtocol::Ftps, Some(PASSWORD)).expect("answered"));

    assert_eq!(label, format!("ftps://{USER}@127.0.0.1:{}", ftp.server.port()));
    assert_eq!(home, "/");
    assert_eq!(ftp.pool.fs(site).expect("a site").label(), label);
    assert_eq!(ftp.server.passwords(), ["not it", PASSWORD]);
}

#[test]
fn a_connected_server_is_one_site_and_a_later_answer_is_not_used() {
    let ftp = Ftp::offered();
    let (first, ..) = connected(ftp.connect(RemoteProtocol::Ftps, Some(PASSWORD)).expect("connected"));
    let (second, ..) = connected(ftp.connect(RemoteProtocol::Ftps, None).expect("connected"));

    assert_eq!(first, second);
    assert!(ftp.pool.is_connected(&ftp.target_for(RemoteProtocol::Ftps)));
    assert_eq!(ftp.server.connections(), 1);
    assert_eq!(ftp.server.password_attempts(), 1);
}

#[test]
fn ftps_and_ftp_to_the_same_server_are_two_sites() {
    let ftp = Ftp::offered();
    let (secure, secure_label, _) = connected(ftp.connect(RemoteProtocol::Ftps, Some(PASSWORD)).expect("connected"));

    assert!(!ftp.pool.is_connected(&ftp.target_for(RemoteProtocol::Ftp)));
    assert_eq!(
        ftp.connect(RemoteProtocol::Ftp, None).expect("answered"),
        needed(SecretKind::Password, false, None),
        "the plain site has its own question"
    );

    let (plain, plain_label, _) = connected(ftp.connect(RemoteProtocol::Ftp, Some(PASSWORD)).expect("connected"));

    assert_ne!(secure, plain);
    assert!(
        secure_label.starts_with("ftps://") && plain_label.starts_with("ftp://"),
        "{secure_label} {plain_label}"
    );

    ftp.pool.disconnect(plain);

    assert!(ftp.pool.is_connected(&ftp.target_for(RemoteProtocol::Ftps)));
    assert!(!ftp.pool.is_connected(&ftp.target_for(RemoteProtocol::Ftp)));
    assert!(ftp.pool.fs(secure).is_ok());
    assert!(ftp.pool.fs(plain).is_err());
}

#[test]
fn an_anonymous_user_is_signed_in_without_a_question() {
    let ftp = Ftp::offered();

    for user in ["anonymous", "ftp"] {
        let mut target = ftp.target_for(RemoteProtocol::Ftps);

        target.user = Some(user.to_owned());

        let (site, label, _) = connected(ftp.connect_target(&target, None).expect("connected"));

        assert_eq!(label, format!("ftps://{user}@127.0.0.1:{}", ftp.server.port()));
        assert!(
            ftp.pool
                .fs(site)
                .expect("a site")
                .read_dir(&path("/"), &AtomicBool::new(false))
                .is_ok()
        );
    }

    assert_eq!(ftp.server.passwords(), ["anonymous@", "anonymous@"]);
}

#[test]
fn an_answer_that_was_not_asked_for_is_refused_and_nothing_is_sent() {
    let ftp = Ftp::offered();
    let error = ftp
        .answer_unasked(&ftp.target_for(RemoteProtocol::Ftps), PASSWORD)
        .expect_err("refused");

    assert_eq!(error.kind(), ErrorKind::InvalidInput);
    ftp.assert_clean(&error);
    assert_eq!((ftp.server.connections(), ftp.server.password_attempts()), (0, 0));
}

#[test]
fn a_target_that_cannot_be_used_is_refused_before_anything_is_sent() {
    let ftp = Ftp::offered();
    let wrong = |change: &dyn Fn(&mut pairpane_core::model::ConnectTarget)| {
        let mut target = ftp.target_for(RemoteProtocol::Ftps);

        change(&mut target);

        let error = ftp.connect_target(&target, None).expect_err("refused");

        assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
        ftp.assert_clean(&error);
    };

    wrong(&|target| target.user = None);
    wrong(&|target| target.user = Some("  ".to_owned()));
    wrong(&|target| target.port = Some(0));
    wrong(&|target| target.key_file = Some("~/.ssh/id_ed25519".to_owned()));
    wrong(&|target| target.host = "bad host".to_owned());

    assert_eq!(ftp.server.connections(), 0);
}

#[test]
fn a_password_a_command_line_cannot_carry_is_refused_without_being_sent() {
    let ftp = Ftp::offered();

    assert_eq!(
        ftp.connect(RemoteProtocol::Ftps, None).expect("answered"),
        needed(SecretKind::Password, false, None)
    );

    let error = ftp
        .connect(RemoteProtocol::Ftps, Some("line\r\nbreak"))
        .expect_err("refused");

    assert_eq!(error.kind(), ErrorKind::InvalidInput);
    assert_eq!(ftp.server.password_attempts(), 0);
}
