//! A pinned certificate: an FTPS server whose certificate the system does not trust is connected to when the user trusted
//! that certificate (its SHA-256), on the control connection and on every data connection, and for nothing else: not for
//! another certificate, not before the pin was given, and not for a server that is connected under another pin.

use std::fs;
use std::io::{self, ErrorKind};
use std::sync::atomic::AtomicBool;

use pairpane_core::archive::Password;
use pairpane_core::model::{ConnectOutcome, ConnectTarget, RemoteProtocol, SecretKind};
use pairpane_core::vfs::WriteEnd;
use pretty_assertions::assert_eq;

use super::ftp::{Ftp, PASSWORD, list, names, read_file};
use super::{Prompt, needed, path};
use crate::test_server::ftp::{CertKind, FtpSettings, Tls};
use crate::{CertPin, CertProblem, Secret, refused_certificate};

const NOT_TRUSTED: &str = "the server's certificate is not trusted by this computer";
const CHANGED: &str = "the server's certificate is not the one trusted for this connection; the connection was refused";

/// A server with a certificate of this `kind` that the client's test root judges (so the refusal is for that kind).
fn serving(cert: CertKind, tls: Tls) -> Ftp {
    Ftp::new(FtpSettings {
        tls,
        cert,
        ..FtpSettings::default()
    })
}

fn pin_of(ftp: &Ftp) -> CertPin {
    CertPin::of_der(&ftp.server.cert_der())
}

/// Connects to the server as FTPS, with `pin` trusted, giving `password` as the answer to the question for it.
fn connect(ftp: &Ftp, pin: Option<&CertPin>, password: Option<&str>) -> io::Result<ConnectOutcome> {
    let target = ftp.target_for(RemoteProtocol::Ftps);

    ftp.pool
        .connect_pinned(&target, answer(ftp, &target, password), pin, Prompt::new(true))
}

fn answer(ftp: &Ftp, target: &ConnectTarget, password: Option<&str>) -> Option<Secret> {
    let text = password?;

    ftp.pool.assume_asked(target, SecretKind::Password);

    Some(Secret {
        kind: SecretKind::Password,
        value: Password::new(text.to_owned()),
    })
}

/// The connect is refused, with no password sent and nothing in the error that says where it went.
fn refused(ftp: &Ftp, result: io::Result<ConnectOutcome>) -> io::Error {
    let error = result.expect_err("refused");

    assert_eq!(error.kind(), ErrorKind::PermissionDenied, "{error}");
    ftp.assert_clean(&error);
    assert_eq!(ftp.server.password_attempts(), 0, "the password was sent");

    error
}

/// The connection that the server accepted, and the files it gives.
fn site_of(ftp: &Ftp, outcome: ConnectOutcome) -> std::sync::Arc<dyn pairpane_core::vfs::RemoteFs> {
    match outcome {
        ConnectOutcome::Connected { site, .. } => ftp.pool.fs(site).expect("a site"),
        other => panic!("expected a connection, got {other:?}"),
    }
}

#[test]
fn a_self_signed_certificate_is_refused_with_its_pin_and_trusted_by_it() {
    let ftp = serving(CertKind::SelfSigned, Tls::Offered);
    let error = refused(&ftp, connect(&ftp, None, None));

    assert_eq!(error.to_string(), NOT_TRUSTED);
    assert_eq!(
        refused_certificate(&error),
        Some((CertProblem::NotTrusted, pin_of(&ftp))),
        "the refusal carries the pin of the certificate that was presented"
    );

    ftp.server.put("a.txt", b"pinned");

    // With the pin, the question for the password is the answer, and then the password signs in.
    let pin = pin_of(&ftp);

    assert_eq!(
        connect(&ftp, Some(&pin), None).expect("answered"),
        needed(SecretKind::Password, false, None)
    );
    assert_eq!(ftp.server.password_attempts(), 0);

    let outcome = connect(&ftp, Some(&pin), Some(PASSWORD)).expect("connected");
    let fs = site_of(&ftp, outcome);

    assert_eq!(names(&*fs, "/"), ["a.txt"]);
    assert_eq!(read_file(&*fs, "/a.txt").expect("a file"), b"pinned");
}

#[test]
fn a_certificate_for_another_name_and_an_expired_one_are_trusted_by_their_pins() {
    for (cert, problem, text) in [
        (
            CertKind::WrongName,
            CertProblem::WrongName,
            "the server's certificate is for another name",
        ),
        (
            CertKind::Expired,
            CertProblem::Expired,
            "the server's certificate has expired or is not valid yet",
        ),
    ] {
        let ftp = serving(cert, Tls::Offered);
        let error = refused(&ftp, connect(&ftp, None, Some(PASSWORD)));

        assert_eq!(error.to_string(), text);
        assert_eq!(refused_certificate(&error), Some((problem, pin_of(&ftp))), "{cert:?}");

        let outcome = connect(&ftp, Some(&pin_of(&ftp)), Some(PASSWORD)).expect("connected");

        assert!(
            matches!(outcome, ConnectOutcome::Connected { .. }),
            "{cert:?}: {outcome:?}"
        );
    }
}

#[test]
fn a_certificate_of_an_authority_the_system_does_not_know_is_pinnable_and_then_trusted() {
    // No test root: the platform's verifier judges, and it knows nothing of the test authority.
    let ftp = Ftp::untrusting(FtpSettings::default());
    let error = refused(&ftp, connect(&ftp, None, Some(PASSWORD)));

    assert_eq!(error.to_string(), NOT_TRUSTED);

    let (problem, pin) = refused_certificate(&error).expect("it may be trusted");

    assert_eq!(problem, CertProblem::NotTrusted);
    assert_eq!(pin, pin_of(&ftp));

    let outcome = connect(&ftp, Some(&pin), Some(PASSWORD)).expect("connected");
    let fs = site_of(&ftp, outcome);

    assert_eq!(names(&*fs, "/"), Vec::<String>::new());
    assert_eq!(ftp.server.password_attempts(), 1);
}

#[test]
fn a_certificate_that_is_not_the_pinned_one_is_refused_as_changed() {
    let ftp = serving(CertKind::SelfSigned, Tls::Offered);
    let other = CertPin::of_der(b"another certificate");

    // First as the user would (no password yet), then with the password given: it is not sent in either case.
    for password in [None, Some(PASSWORD)] {
        let error = refused(&ftp, connect(&ftp, Some(&other), password));

        assert_eq!(error.to_string(), CHANGED);
        assert_eq!(
            refused_certificate(&error),
            None,
            "a changed certificate is never offered for trust"
        );
    }

    assert!(!ftp.pool.is_connected(&ftp.target_for(RemoteProtocol::Ftps)));
}

#[test]
fn a_pin_does_not_make_a_certificate_the_system_trusts_any_less_trusted() {
    let ftp = serving(CertKind::Trusted, Tls::Offered);
    let any = CertPin::of_der(b"a pin that is not this server's");

    // The system trusts it, so the pin is not looked at: the connect is made, and a site opened without a pin goes to any.
    let first = connect(&ftp, Some(&any), Some(PASSWORD)).expect("connected");

    assert!(matches!(first, ConnectOutcome::Connected { .. }), "{first:?}");
    assert_eq!(connect(&ftp, Some(&any), None).expect("the same site"), first);

    let ftp = serving(CertKind::Trusted, Tls::Offered);
    let first = connect(&ftp, None, Some(PASSWORD)).expect("connected");

    assert_eq!(connect(&ftp, None, None).expect("the same site"), first);
    assert_eq!(connect(&ftp, Some(&any), None).expect("the same site"), first);
}

/// The site `first`, opened with `pin`, is given to a connect with that pin and to no other: without a pin it is a
/// certificate that is not trusted, with another a certificate that changed, with no question and no password sent.
fn assert_held_by(ftp: &Ftp, pin: &CertPin, first: &ConnectOutcome) {
    let attempts = ftp.server.password_attempts();

    assert!(matches!(first, ConnectOutcome::Connected { .. }), "{first:?}");
    assert_eq!(&connect(ftp, Some(pin), None).expect("the same site"), first);

    let unpinned = connect(ftp, None, None).expect_err("refused");

    assert_eq!(unpinned.kind(), ErrorKind::PermissionDenied);
    assert_eq!(unpinned.to_string(), NOT_TRUSTED);
    assert_eq!(refused_certificate(&unpinned), None);
    ftp.assert_clean(&unpinned);

    let other = connect(ftp, Some(&CertPin::of_der(b"another certificate")), None).expect_err("refused");

    assert_eq!(other.kind(), ErrorKind::PermissionDenied);
    assert_eq!(other.to_string(), CHANGED);
    assert_eq!(refused_certificate(&other), None);
    ftp.assert_clean(&other);

    // The site is still there, and nothing opened a connection or sent a password for these.
    assert!(ftp.pool.is_connected(&ftp.target_for(RemoteProtocol::Ftps)));
    assert_eq!(ftp.server.password_attempts(), attempts);
    assert_eq!(ftp.server.connections(), 1);
    assert_eq!(&connect(ftp, Some(pin), None).expect("the same site"), first);
}

#[test]
fn a_site_held_by_a_pin_is_only_given_to_a_connect_with_the_same_pin() {
    let ftp = serving(CertKind::SelfSigned, Tls::Offered);
    let pin = pin_of(&ftp);
    let first = connect(&ftp, Some(&pin), Some(PASSWORD)).expect("connected");

    assert_held_by(&ftp, &pin, &first);
}

#[test]
fn a_site_opened_with_a_pin_is_held_by_it_also_when_the_system_trusted_the_certificate() {
    // The site's verifier accepts the pin on every later connection (a reopened one, a data one), so a connect that does not
    // have exactly that pin is not given the site, whether or not the pin was what let the first handshake through.
    let ftp = serving(CertKind::Trusted, Tls::Offered);
    let pin = CertPin::of_der(b"a pin that is not this server's");
    let first = connect(&ftp, Some(&pin), Some(PASSWORD)).expect("connected");

    assert_held_by(&ftp, &pin, &first);
}

#[test]
fn a_pin_is_for_an_ftps_connection_only() {
    let ftp = serving(CertKind::SelfSigned, Tls::Offered);
    let pin = pin_of(&ftp);

    for protocol in [RemoteProtocol::Ftp, RemoteProtocol::Sftp] {
        let target = ftp.target_for(protocol);
        let error = ftp
            .pool
            .connect_pinned(&target, None, Some(&pin), Prompt::new(true))
            .expect_err("refused");

        assert_eq!(error.kind(), ErrorKind::InvalidInput, "{protocol:?}");
        assert_eq!(
            error.to_string(),
            "a certificate can only be trusted for an FTPS connection"
        );
        ftp.assert_clean(&error);
    }

    assert_eq!(ftp.server.connections(), 0);
}

#[test]
fn listings_and_files_come_over_data_connections_that_are_held_to_the_pin() {
    let ftp = serving(CertKind::SelfSigned, Tls::Required);

    ftp.server.put("docs/a.txt", b"over TLS");
    ftp.server.put("docs/sub/b.bin", &[0, 1, 2, 255]);

    let pin = pin_of(&ftp);
    let outcome = connect(&ftp, Some(&pin), Some(PASSWORD)).expect("connected");
    let fs = site_of(&ftp, outcome);

    // The server refuses a listing and a file without TLS (`PROT P`), and every transfer shakes hands on its own.
    assert_eq!(names(&*fs, "/docs"), ["a.txt", "sub"]);
    assert_eq!(read_file(&*fs, "/docs/a.txt").expect("a file"), b"over TLS");
    assert_eq!(read_file(&*fs, "/docs/sub/b.bin").expect("a file"), [0, 1, 2, 255]);

    // The connections that did this are the site's own, each held to the pin: one that opens later is too.
    let listed = list(&*fs, "/docs/sub");

    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].meta.size, 4);
}

#[test]
fn a_saved_password_is_offered_to_a_server_held_by_a_pin_and_to_no_other() {
    let ftp = serving(CertKind::SelfSigned, Tls::Offered);
    let target = ftp.target_for(RemoteProtocol::Ftps);
    let pin = pin_of(&ftp);
    let asked = std::cell::Cell::new(0);
    let saved = || {
        asked.set(asked.get() + 1);

        Some(Password::new(PASSWORD.to_owned()))
    };

    // The certificate is refused before the password is looked for, and before anything is sent.
    let refusal = ftp
        .pool
        .connect_saved(&target, None, saved, Prompt::new(true))
        .expect_err("refused");

    assert_eq!(
        refused_certificate(&refusal).map(|(problem, _)| problem),
        Some(CertProblem::NotTrusted)
    );
    assert_eq!(asked.get(), 0);
    assert_eq!(ftp.server.password_attempts(), 0);

    let outcome = ftp
        .pool
        .connect_saved(&target, Some(&pin), saved, Prompt::new(true))
        .expect("connected");

    assert!(matches!(outcome, ConnectOutcome::Connected { .. }), "{outcome:?}");
    assert_eq!(asked.get(), 1);
    assert_eq!(ftp.server.passwords(), [PASSWORD]);
}

#[test]
fn files_written_and_moved_go_over_data_connections_that_are_held_to_the_pin() {
    let ftp = serving(CertKind::SelfSigned, Tls::Required);
    let pin = pin_of(&ftp);
    let outcome = connect(&ftp, Some(&pin), Some(PASSWORD)).expect("connected");
    let fs = site_of(&ftp, outcome);
    let never = AtomicBool::new(false);

    // The server refuses the data of a store without TLS (`PROT P`), and the certificate of it is judged on its own.
    let mut writer = fs.create_new(&path("/up.bin"), 0o600).expect("created");

    writer.write(b"over a pinned TLS", &never).expect("written");

    let end = WriteEnd {
        mode: 0o640,
        modified_s: None,
        sync: true,
    };

    assert_eq!(writer.finish(&end, &never).meta.expect("whole").size, 17);
    assert_eq!(
        fs::read(ftp.server.root().join("up.bin")).expect("file"),
        b"over a pinned TLS"
    );

    assert!(fs.can_move(), "FTPS moves");
    fs.rename(&path("/up.bin"), &path("/moved.bin")).expect("moved");
    assert_eq!(read_file(&*fs, "/moved.bin").expect("a file"), b"over a pinned TLS");
    assert!(!ftp.server.root().join("up.bin").exists());
}
