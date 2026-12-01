//! Plain FTP, which is only used when the user chose it.

use std::io::ErrorKind;

use pairpane_core::model::{ConnectOutcome, RemoteProtocol, SecretKind};
use pretty_assertions::assert_eq;

use super::{Ftp, PASSWORD, USER, names, read_file};
use crate::test_server::ftp::Tls;
use crate::tests::needed;

#[test]
fn plain_ftp_signs_in_lists_and_sends_a_file() {
    let ftp = Ftp::with_tls(Tls::Off);

    ftp.server.put("docs/a.txt", b"in the clear");

    assert_eq!(
        ftp.connect(RemoteProtocol::Ftp, None).expect("answered"),
        needed(SecretKind::Password, false, None)
    );

    let ConnectOutcome::Connected { site, label, home } =
        ftp.connect(RemoteProtocol::Ftp, Some(PASSWORD)).expect("connected")
    else {
        panic!("not connected");
    };
    let fs = ftp.pool.fs(site).expect("a site");

    assert_eq!(label, format!("ftp://{USER}@127.0.0.1:{}", ftp.server.port()));
    assert_eq!(home, "/");
    assert_eq!(names(&*fs, "/"), ["docs"]);
    assert_eq!(names(&*fs, "/docs"), ["a.txt"]);
    assert_eq!(read_file(&*fs, "/docs/a.txt").expect("a file"), b"in the clear");
}

#[test]
fn plain_ftp_works_with_a_server_that_offers_tls_too() {
    let ftp = Ftp::offered();

    ftp.server.put("a.txt", b"x");

    assert_eq!(names(&*ftp.fs(RemoteProtocol::Ftp), "/"), ["a.txt"]);
}

#[test]
fn plain_ftp_to_a_server_that_requires_tls_is_refused_with_a_fixed_text() {
    let ftp = Ftp::with_tls(Tls::Required);

    for password in [None, Some(PASSWORD)] {
        let error = ftp.connect(RemoteProtocol::Ftp, password).expect_err("refused");

        assert_eq!(
            (error.kind(), error.to_string()),
            (ErrorKind::Other, "the server refused it".to_owned())
        );
        ftp.assert_clean(&error);
    }

    assert_eq!(ftp.server.password_attempts(), 0, "the server never took a password");
    assert!(!ftp.pool.is_connected(&ftp.target_for(RemoteProtocol::Ftp)));
}
