//! FTPS: a certificate that is not good is refused for its reason, and nothing is sent to a server that cannot be trusted:
//! no password, and no plain FTP in place of FTPS.

use std::io::ErrorKind;
use std::sync::atomic::AtomicBool;

use pairpane_core::model::{ConnectOutcome, RemoteProtocol};
use pretty_assertions::assert_eq;

use super::{Ftp, PASSWORD, list, names, read_file};
use crate::ftp::FORCE_CUT;
use crate::test_server::ftp::{CertKind, FtpSettings, Tls};
use crate::tests::path;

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

/// Takes the data of `name` to have ended without the closing message of TLS (what someone on the way makes of it).
fn cut_data_of(name: &str) {
    FORCE_CUT.lock().expect("the list").push(format!("/{name}"));
}

#[test]
fn a_file_whose_secure_data_was_cut_is_whole_when_the_server_still_says_its_size() {
    let ftp = Ftp::with_tls(Tls::Required);

    ftp.server.put("cut-same.bin", b"ten bytes!!");
    cut_data_of("cut-same.bin");

    let fs = ftp.fs(RemoteProtocol::Ftps);

    assert_eq!(read_file(&*fs, "/cut-same.bin").expect("a file"), b"ten bytes!!");

    // The connection went back whole, and the next read is on it.
    assert_eq!(read_file(&*fs, "/cut-same.bin").expect("a file"), b"ten bytes!!");
    assert_eq!(ftp.server.connections(), 1);
}

#[test]
fn a_file_whose_secure_data_was_cut_fails_when_it_has_another_size_by_now() {
    let ftp = Ftp::with_tls(Tls::Required);

    ftp.server.put("cut-grown.bin", b"ten bytes!!");
    cut_data_of("cut-grown.bin");

    let fs = ftp.fs(RemoteProtocol::Ftps);
    let mut reader = fs.open_read(&path("/cut-grown.bin")).expect("a file");

    let cancel = AtomicBool::new(false);
    let mut buffer = [0_u8; 64];

    // The server opened the file when the first bytes came. A longer file takes its place after that (the server goes on
    // sending the one it opened), as a file that has grown does.
    assert!(reader.read(&mut buffer[..4], &cancel).expect("the first bytes") > 0);

    let root = ftp.server.root();

    std::fs::write(root.join("cut-grown.new"), b"ten bytes!! and more").expect("written");
    std::fs::rename(root.join("cut-grown.new"), root.join("cut-grown.bin")).expect("replaced");

    let error = loop {
        match reader.read(&mut buffer, &cancel) {
            Ok(0) => panic!("the file was taken as whole"),
            Ok(_) => {}
            Err(error) => break error,
        }
    };

    assert_eq!(error.kind(), ErrorKind::Other);
    assert_eq!(error.to_string(), "the file changed while it was being read");
    ftp.assert_clean(&error);

    // The failure is the reader's for good, and the site opens a connection for the next call.
    assert_eq!(
        reader.read(&mut buffer, &cancel).expect_err("failed").to_string(),
        "the file changed while it was being read"
    );
    assert_eq!(names(&*fs, "/"), ["cut-grown.bin"]);
    assert_eq!(
        read_file(&*fs, "/cut-grown.bin").expect("the new file"),
        b"ten bytes!! and more"
    );
}
