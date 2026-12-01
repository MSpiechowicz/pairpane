//! FTPS: a certificate that is not good is refused for its reason, and nothing is sent to a server that cannot be trusted:
//! no password, and no plain FTP in place of FTPS.

use std::io::ErrorKind;

use pairpane_core::model::{ConnectOutcome, RemoteProtocol};
use pretty_assertions::assert_eq;

use super::{Ftp, PASSWORD, list, names, read_file};
use crate::test_server::ftp::{CertKind, FtpSettings, Tls};

fn refused_for(cert: CertKind, message: &str) {
    let ftp = Ftp::new(FtpSettings {
        tls: Tls::Offered,
        cert,
        ..FtpSettings::default()
    });

    // First as the user would (no password yet), then with the password given: it is not sent in either case.
    for password in [None, Some(PASSWORD)] {
        let error = ftp.connect(RemoteProtocol::Ftps, password).expect_err("refused");

        assert_eq!(error.kind(), ErrorKind::PermissionDenied, "{cert:?}: {error}");
        assert_eq!(error.to_string(), message, "{cert:?}");
        ftp.assert_clean(&error);
        assert_eq!(ftp.server.password_attempts(), 0, "{cert:?}: the password was sent");
    }

    assert!(!ftp.pool.is_connected(&ftp.target_for(RemoteProtocol::Ftps)));
}

#[test]
fn a_certificate_the_system_does_not_trust_is_refused() {
    // No test root: the platform's verifier judges, and it knows nothing of the test authority.
    let ftp = Ftp::untrusting(FtpSettings::default());

    for password in [None, Some(PASSWORD)] {
        let error = ftp.connect(RemoteProtocol::Ftps, password).expect_err("refused");

        assert_eq!(error.kind(), ErrorKind::PermissionDenied, "{error}");
        assert_eq!(
            error.to_string(),
            "the server's certificate is not trusted by this computer"
        );
        ftp.assert_clean(&error);
    }

    assert_eq!(ftp.server.password_attempts(), 0);
}

#[test]
fn a_certificate_for_another_name_is_refused() {
    refused_for(CertKind::WrongName, "the server's certificate is for another name");
}

#[test]
fn an_expired_certificate_is_refused() {
    refused_for(
        CertKind::Expired,
        "the server's certificate has expired or is not valid yet",
    );
}

#[test]
fn a_self_signed_certificate_is_refused() {
    refused_for(
        CertKind::SelfSigned,
        "the server's certificate is not trusted by this computer",
    );
}

#[test]
fn a_server_without_ftps_is_not_used_in_the_clear_in_place_of_it() {
    let ftp = Ftp::with_tls(Tls::Off);
    let error = ftp.connect(RemoteProtocol::Ftps, Some(PASSWORD)).expect_err("refused");

    assert_eq!(error.kind(), ErrorKind::Unsupported);
    assert_eq!(error.to_string(), "this server does not offer FTPS");
    ftp.assert_clean(&error);
    assert_eq!(ftp.server.password_attempts(), 0);
    assert!(!ftp.pool.is_connected(&ftp.target_for(RemoteProtocol::Ftps)));
}

#[test]
fn a_server_that_requires_tls_lists_and_sends_files_over_tls_data_connections() {
    let ftp = Ftp::with_tls(Tls::Required);

    ftp.server.put("docs/a.txt", b"over TLS");
    ftp.server.put("docs/sub/b.bin", &[0, 1, 2, 255]);

    // The server refuses a sign-in, a listing and a file without TLS (`PROT P`), so every one of these shows the protocol.
    let fs = ftp.fs(RemoteProtocol::Ftps);

    assert_eq!(names(&*fs, "/docs"), ["a.txt", "sub"]);
    assert_eq!(names(&*fs, "/docs/sub"), ["b.bin"]);
    assert_eq!(read_file(&*fs, "/docs/a.txt").expect("a file"), b"over TLS");
    assert_eq!(read_file(&*fs, "/docs/sub/b.bin").expect("a file"), [0, 1, 2, 255]);
    assert_eq!(list(&*fs, "/docs")[0].meta.size, 8);
}

#[test]
fn the_certificate_is_checked_against_the_name_as_typed() {
    let ftp = Ftp::offered();
    let mut target = ftp.target_for(RemoteProtocol::Ftps);

    target.host = "localhost".to_owned();

    let outcome = ftp.connect_target(&target, None).expect("answered");

    assert!(matches!(outcome, ConnectOutcome::SecretNeeded { .. }), "{outcome:?}");

    let connected = ftp.connect_target(&target, Some(PASSWORD)).expect("connected");

    assert!(matches!(connected, ConnectOutcome::Connected { .. }), "{connected:?}");
}
