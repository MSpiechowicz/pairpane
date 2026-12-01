//! Tests of the certificate of a saved FTPS connection, through `Saved::connect`: the question about a certificate that this
//! computer does not trust is asked once, for a connection that has none and no password typed, and Yes keeps it with the
//! record; a certificate that is not the one kept is refused with no question and no password sent; and the page cannot give
//! one. The server's certificate is made by the test server, and the client trusts its test authority only, so a server
//! whose certificate is not from it is one this computer does not trust.

use std::sync::Arc;

use pairpane_core::model::{
    ConnectOutcome, IpcErrorCode, RemoteProtocol, SavedConnectOutcome, SavedSite, SavedSiteInput,
};
use pairpane_remote::test_server::ftp::{CertKind, Tls};
use pairpane_remote::{CertPin, CertProblem, SiteBook};
use tauri::async_runtime::block_on;

use super::fixtures::{Fixture, Kept};
use super::ftp_tests::{FtpFixture, PASSWORD};
use super::saved_ftp_tests::{
    CertAnswers, Change, assert_asks, assert_clean, assert_connected, connect, fixed, input, other_servers,
};

const NOT_TRUSTED: &str = "the server's certificate is not trusted by this computer";
const WRONG_NAME: &str = "the server's certificate is for another name";
const EXPIRED: &str = "the server's certificate has expired or is not valid yet";
const CHANGED: &str = "the server's certificate is not the one trusted for this connection; the connection was refused";
const TRUSTED: &str = "The server's certificate is trusted for this connection from now on.";
const NOT_KEPT: &str = "The certificate could not be kept with the connection; you will be asked again.";

/// What the page does to the record while the user is asked: the book, the id and a certificate it may give.
type Meanwhile = fn(&SiteBook, &str, &str);

/// A server whose `cert` the client's test authority judges, and a saved FTPS connection to it.
fn ftps(cert: CertKind) -> (FtpFixture, Kept, SavedSite) {
    let ftp = FtpFixture::new(RemoteProtocol::Ftps, Tls::Required, cert);
    let kept = Kept::new();
    let site = kept.add(input(&ftp, "Secure", RemoteProtocol::Ftps, false));

    ftp.remotes
        .pool()
        .expect("a pool")
        .trust_test_root(&ftp.server.ca_der());

    (ftp, kept, site)
}

fn pin_of(ftp: &FtpFixture) -> CertPin {
    CertPin::of_der(&ftp.server.cert_der())
}

/// The certificate the record has (none for one that is gone).
fn certificate_of(kept: &Kept, site: &SavedSite) -> Option<String> {
    kept.book().get(&site.id).ok()?.certificate
}

/// The first connect of `site`, which the user answers Yes to: it asks for the password, says that the certificate is trusted
/// and has kept it with the record.
fn yes_first(ftp: &FtpFixture, kept: &Kept, site: &SavedSite, prompt: &Arc<CertAnswers>) -> SavedConnectOutcome {
    let first = connect(kept, ftp, &site.id, None, false, prompt).expect("an outcome");

    assert_asks(&first);
    assert_eq!(first.note.as_deref(), Some(TRUSTED));
    assert_eq!(certificate_of(kept, site), Some(pin_of(ftp).to_hex()));

    first
}

/// `done` (a connection) is closed and connected again, as the list does: nothing is asked and the saved password is used.
fn reconnect(ftp: &FtpFixture, kept: &Kept, site: &SavedSite, done: SavedConnectOutcome, prompt: &Arc<CertAnswers>) {
    let ConnectOutcome::Connected { site: open, .. } = done.outcome else {
        unreachable!("connected above");
    };

    block_on(ftp.remotes.disconnect(open)).expect("closed");

    let again = connect(kept, ftp, &site.id, None, false, prompt).expect("an outcome");

    assert_connected(&again);
    assert_eq!(again.note, None);
    assert_eq!(prompt.questions(), 1);
    assert_eq!(ftp.server.passwords(), [PASSWORD, PASSWORD]);
}

#[test]
fn a_certificate_that_is_not_trusted_is_asked_about_and_refused_when_the_user_says_no() {
    let kinds = [
        (CertKind::SelfSigned, CertProblem::NotTrusted, NOT_TRUSTED),
        (CertKind::WrongName, CertProblem::WrongName, WRONG_NAME),
        (CertKind::Expired, CertProblem::Expired, EXPIRED),
    ];

    for (kind, problem, text) in kinds {
        let (ftp, kept, site) = ftps(kind);
        let prompt = CertAnswers::new(false);
        let refused = connect(&kept, &ftp, &site.id, None, false, &prompt);

        assert_eq!(fixed(refused, &ftp, &kept), (IpcErrorCode::Forbidden, text.to_owned()));

        let asked = prompt.asked.lock().expect("questions").clone();
        let [question] = asked.as_slice() else {
            panic!("one question: {asked:?}");
        };

        assert_eq!(
            (
                question.host.as_str(),
                question.port,
                question.name.as_str(),
                question.problem
            ),
            ("127.0.0.1", ftp.server.port(), "Secure", problem)
        );
        assert_eq!(question.fingerprint, pin_of(&ftp).fingerprint());
        assert_eq!(certificate_of(&kept, &site), None, "nothing is written");
        assert_eq!(ftp.server.password_attempts(), 0);
        assert!(kept.passwords.calls().is_empty());
    }
}

#[test]
fn yes_keeps_the_certificate_with_the_connection_and_the_next_connect_asks_nothing() {
    let (ftp, kept, site) = ftps(CertKind::SelfSigned);
    let prompt = CertAnswers::new(true);

    let first = yes_first(&ftp, &kept, &site, &prompt);

    assert_clean(first.note.as_deref().unwrap_or_default(), &ftp, &kept);
    assert_eq!(prompt.questions(), 1);
    assert_eq!(first.site.expect("record").certificate, Some(pin_of(&ftp).to_hex()));
    assert_eq!(
        ftp.server.password_attempts(),
        0,
        "no password went before the user decided"
    );

    // The password typed now signs in, over the certificate that is kept.
    let done = connect(&kept, &ftp, &site.id, Some(PASSWORD), true, &prompt).expect("an outcome");

    assert_connected(&done);
    assert_eq!(
        done.note.as_deref(),
        Some("The password was saved in the system keychain.")
    );
    assert_eq!(prompt.questions(), 1, "not asked again");

    reconnect(&ftp, &kept, &site, done, &prompt);
}

#[test]
fn a_saved_password_is_not_sent_to_a_certificate_that_was_just_trusted_and_is_used_once_it_is_kept() {
    // A connection that used to pass the system's trust and has a saved password meets a certificate it does not trust (a
    // server in the middle): one Yes must not hand it the password of the keychain.
    let (ftp, kept, site) = ftps(CertKind::SelfSigned);
    let remembered = SavedSite {
        has_password: true,
        ..site.clone()
    };

    kept.passwords.seed(&remembered, PASSWORD);
    kept.book().put(remembered).expect("flagged");

    let prompt = CertAnswers::new(true);

    yes_first(&ftp, &kept, &site, &prompt);

    assert!(kept.passwords.calls().is_empty(), "the keychain was not read");
    assert_eq!(ftp.server.password_attempts(), 0, "no password was sent");
    assert!(
        prompt.asked.lock().expect("questions")[0].has_password,
        "the question is told that a saved password is not sent"
    );

    // The password typed once signs in over the certificate that is kept, and is kept again.
    let done = connect(&kept, &ftp, &site.id, Some(PASSWORD), true, &prompt).expect("an outcome");

    assert_connected(&done);
    assert_eq!(
        done.note.as_deref(),
        Some("The password was saved in the system keychain.")
    );
    assert_eq!(ftp.server.passwords(), [PASSWORD]);

    // From then on the pin and the saved password go together, and nothing is asked.
    reconnect(&ftp, &kept, &site, done, &prompt);

    assert_eq!(kept.passwords.calls(), ["set", "get"]);
}

#[test]
fn a_connect_that_fails_after_yes_still_says_that_the_certificate_is_trusted() {
    let (ftp, kept, site) = ftps(CertKind::SelfSigned);
    let pool = ftp.remotes.pool().expect("a pool");
    // The pool goes away while the user decides, so the connect that Yes was for cannot be made.
    let prompt = CertAnswers::doing(true, Some(Box::new(move || pool.shut_down())));
    let failed = connect(&kept, &ftp, &site.id, None, false, &prompt);

    assert_eq!(
        fixed(failed, &ftp, &kept),
        (IpcErrorCode::Io, format!("the connection is closed {TRUSTED}"))
    );
    assert_eq!(certificate_of(&kept, &site), Some(pin_of(&ftp).to_hex()));
}

#[test]
fn a_connect_asked_the_same_goes_on_with_the_certificate_that_another_one_kept() {
    let (ftp, kept, site) = ftps(CertKind::SelfSigned);
    let (book, id, hex) = (kept.book(), site.id.clone(), pin_of(&ftp).to_hex());
    let prompt = CertAnswers::doing(
        true,
        Some(Box::new(move || {
            let mut site = book.get(&id).expect("record");

            site.certificate = Some(hex.clone());
            book.put(site).expect("another connect kept it");
        })),
    );
    let done = connect(&kept, &ftp, &site.id, None, false, &prompt).expect("an outcome");

    assert_asks(&done);
    assert_eq!(done.note.as_deref(), Some(TRUSTED));
    assert_eq!(certificate_of(&kept, &site), Some(pin_of(&ftp).to_hex()));
}

#[test]
fn a_certificate_that_is_not_the_one_kept_is_refused_with_no_question_and_no_password_sent() {
    let (ftp, kept, site) = ftps(CertKind::SelfSigned);
    let other = CertPin::of_der(b"another certificate");
    let forged = SavedSite {
        certificate: Some(other.to_hex()),
        has_password: true,
        ..site.clone()
    };

    kept.passwords.seed(&forged, PASSWORD);
    kept.book().put(forged).expect("written");

    let prompt = CertAnswers::new(true);

    for answer in [None, Some(PASSWORD)] {
        let refused = connect(&kept, &ftp, &site.id, answer, true, &prompt);

        assert_eq!(
            fixed(refused, &ftp, &kept),
            (IpcErrorCode::Forbidden, CHANGED.to_owned())
        );
    }

    assert_eq!(prompt.questions(), 0);
    assert_eq!(ftp.server.password_attempts(), 0);
    assert!(kept.passwords.calls().is_empty());
    assert_eq!(
        certificate_of(&kept, &site),
        Some(other.to_hex()),
        "the record is as it was"
    );
}

#[test]
fn the_certificate_is_not_asked_about_for_a_password_that_was_typed_or_a_connect_that_is_not_saved() {
    let (ftp, kept, site) = ftps(CertKind::SelfSigned);
    let prompt = CertAnswers::new(true);

    // A password typed answers a question of an earlier connect; the certificate is not asked about after it.
    let typed = connect(&kept, &ftp, &site.id, Some(PASSWORD), false, &prompt);

    assert_eq!(
        fixed(typed, &ftp, &kept),
        (IpcErrorCode::Forbidden, NOT_TRUSTED.to_owned())
    );
    assert_eq!(prompt.questions(), 0);
    assert_eq!(certificate_of(&kept, &site), None);

    // A connection that was not saved (`remote_connect`) never asks: it is refused as it was.
    let adhoc = block_on(ftp.remotes.connect(ftp.target(), None, None, prompt.clone()));

    assert_eq!(
        fixed(adhoc, &ftp, &kept),
        (IpcErrorCode::Forbidden, NOT_TRUSTED.to_owned())
    );
    assert_eq!(prompt.questions(), 0);
    assert_eq!(ftp.server.password_attempts(), 0);
}

#[test]
fn an_edit_keeps_the_certificate_only_when_asked_to_and_for_the_same_server() {
    let (ftp, kept, site) = ftps(CertKind::SelfSigned);

    connect(&kept, &ftp, &site.id, None, false, &CertAnswers::new(true)).expect("trusted");

    let pin = Some(pin_of(&ftp).to_hex());
    let edit = |change: &dyn Fn(&mut SavedSiteInput)| {
        let mut edited = input(&ftp, "Secure", RemoteProtocol::Ftps, false);

        edited.id = Some(site.id.clone());
        change(&mut edited);

        block_on(kept.saved.save(edited)).expect("saved")
    };

    // Kept when the user keeps it, also across a rename.
    assert_eq!(edit(&|edited| edited.keep_certificate = true).certificate, pin);
    assert_eq!(
        edit(&|edited| {
            edited.keep_certificate = true;
            edited.name = "Renamed".to_owned();
        })
        .certificate,
        pin
    );
    assert_eq!(certificate_of(&kept, &site), pin);

    // Not kept: unticked, or for another host, port, user or protocol.
    let unticked: (&str, Change) = ("unticked", &|edited| edited.keep_certificate = false);

    for (what, change) in std::iter::once(unticked).chain(other_servers()) {
        let trusted = SavedSite {
            certificate: pin.clone(),
            ..site.clone()
        };

        kept.book().put(trusted).expect("trusted again");

        let saved = edit(&|edited| {
            edited.keep_certificate = true;
            change(edited);
        });

        assert_eq!(saved.certificate, None, "{what}");
        assert_eq!(certificate_of(&kept, &site), None, "{what}");
    }
}

#[test]
fn the_page_cannot_give_a_certificate_and_a_new_connection_has_none() {
    let (ftp, kept, _) = ftps(CertKind::SelfSigned);
    let hex = pin_of(&ftp).to_hex();
    let sent = format!(
        r#"{{"name":"x","host":"h.example","port":null,"user":"me","keyFile":null,"path":null,"keepPassword":false,"protocol":"ftps","acceptPlain":false,"keepCertificate":true,"certificate":"{hex}"}}"#
    );

    assert!(
        serde_json::from_str::<SavedSiteInput>(&sent).is_err(),
        "an unknown field is refused"
    );

    // `keepCertificate` on a new connection has nothing to keep.
    let mut fresh = input(&ftp, "Fresh", RemoteProtocol::Ftps, false);

    fresh.keep_certificate = true;

    assert_eq!(kept.add(fresh).certificate, None);
}

#[test]
fn a_connection_that_is_not_ftps_never_asks_about_a_certificate() {
    let fixture = Fixture::new();
    let kept = Kept::new();
    let site = kept.add(fixture.input("Work"));
    let prompt = CertAnswers::new(true);
    let sftp = block_on(
        kept.saved
            .connect(&fixture.remotes, site.id.clone(), None, false, prompt.clone()),
    )
    .expect("an outcome");

    assert!(matches!(sftp.outcome, ConnectOutcome::SecretNeeded { .. }), "{sftp:?}");
    assert_eq!(prompt.questions(), 0);
    assert_eq!(certificate_of(&kept, &site), None);

    // A plain FTP server is not asked about either.
    let plain = FtpFixture::new(RemoteProtocol::Ftp, Tls::Off, CertKind::Trusted);
    let record = kept.add(input(&plain, "Plain", RemoteProtocol::Ftp, true));
    let done = connect(&kept, &plain, &record.id, None, false, &prompt).expect("an outcome");

    assert!(matches!(done.outcome, ConnectOutcome::SecretNeeded { .. }), "{done:?}");
    assert_eq!(prompt.questions(), 0);
}

#[test]
fn a_certificate_is_kept_only_for_the_record_that_was_connected_to_and_still_has_none() {
    // Forgotten, sent elsewhere, or already given a certificate while the user decides: the refusal stands, nothing is written.
    let cases: [(&str, Meanwhile); 3] = [
        ("forgotten", |book, id, _| book.remove(id).expect("forgotten")),
        ("elsewhere", |book, id, _| {
            let mut site = book.get(id).expect("record");

            site.host = "localhost".to_owned();
            book.put(site).expect("changed");
        }),
        ("trusting", |book, id, hex| {
            let mut site = book.get(id).expect("record");

            site.certificate = Some(hex.to_owned());
            book.put(site).expect("changed");
        }),
    ];

    for (what, change) in cases {
        let (ftp, kept, site) = ftps(CertKind::SelfSigned);
        let (book, id, hex) = (kept.book(), site.id.clone(), CertPin::of_der(b"x").to_hex());
        let prompt = CertAnswers::doing(true, Some(Box::new(move || change(&book, &id, &hex))));
        let refused = connect(&kept, &ftp, &site.id, None, false, &prompt);

        assert_eq!(
            fixed(refused, &ftp, &kept),
            (IpcErrorCode::Forbidden, NOT_TRUSTED.to_owned()),
            "{what}"
        );
        assert_eq!(prompt.questions(), 1, "{what}");
        assert_ne!(certificate_of(&kept, &site), Some(pin_of(&ftp).to_hex()), "{what}");
        assert_eq!(ftp.server.password_attempts(), 0, "{what}");
    }
}

#[cfg(unix)]
#[test]
fn a_certificate_that_cannot_be_written_is_trusted_for_this_connect_only_and_asked_again() {
    use std::os::unix::fs::PermissionsExt;

    let (ftp, kept, site) = ftps(CertKind::SelfSigned);
    let folder = kept.config.path().to_owned();
    let lock = folder.clone();
    let prompt = CertAnswers::doing(
        true,
        Some(Box::new(move || {
            std::fs::set_permissions(&lock, std::fs::Permissions::from_mode(0o500)).expect("read-only");
        })),
    );

    let done = connect(&kept, &ftp, &site.id, None, false, &prompt).expect("an outcome");

    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).expect("writable");

    assert!(matches!(done.outcome, ConnectOutcome::SecretNeeded { .. }), "{done:?}");
    assert_eq!(done.note.as_deref(), Some(NOT_KEPT));
    assert_eq!(certificate_of(&kept, &site), None);
    assert_eq!(done.site.expect("record").certificate, None);

    // Nothing was kept, so the next connect asks again.
    connect(&kept, &ftp, &site.id, None, false, &prompt).expect("an outcome");

    assert_eq!(prompt.questions(), 2);
}
