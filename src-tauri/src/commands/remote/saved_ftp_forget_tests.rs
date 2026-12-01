//! Tests of what trusting a certificate does to a saved password and to a certificate that could not be kept: Yes forgets the
//! saved password of the connection (it is never sent to a certificate that was trusted at that moment, then or at a later
//! connect), and a certificate that the record could not keep signs in the password typed after it, once.

use pairpane_core::model::{ConnectOutcome, IpcErrorCode, SavedSite, SavedSiteInput};
use pairpane_remote::MemoryMode;
use pairpane_remote::test_server::ftp::CertKind;
use tauri::async_runtime::block_on;

use super::fixtures::Kept;
use super::ftp_tests::{FtpFixture, PASSWORD};
use super::saved_ftp_pin_tests::{NOT_KEPT, TRUSTED, certificate_of, ftps, pin_of, yes_first};
use super::saved_ftp_tests::{CertAnswers, assert_asks, assert_connected, connect, fixed};

const SAVED: &str = "The password was saved in the system keychain.";
const NOT_TRUSTED: &str = "the server's certificate is not trusted by this computer";
const NOT_FORGOTTEN: &str =
    "The saved password could not be removed from the system keychain, so the certificate was not trusted.";

/// A saved FTPS connection that has `PASSWORD` in the keychain, as if it had been remembered when the system trusted the
/// certificate, and the record that says so.
fn remembered(cert: CertKind) -> (FtpFixture, Kept, SavedSite) {
    let (ftp, kept, site) = ftps(cert);
    let site = SavedSite {
        has_password: true,
        ..site
    };

    kept.passwords.seed(&site, PASSWORD);
    kept.book().put(site.clone()).expect("flagged");

    (ftp, kept, site)
}

fn has_password(kept: &Kept, site: &SavedSite) -> bool {
    kept.book().get(&site.id).expect("record").has_password
}

/// `done` is closed.
fn close(ftp: &FtpFixture, done: pairpane_core::model::SavedConnectOutcome) {
    let ConnectOutcome::Connected { site: open, .. } = done.outcome else {
        unreachable!("connected above");
    };

    block_on(ftp.remotes.disconnect(open)).expect("closed");
}

#[test]
fn yes_forgets_the_saved_password_and_it_is_not_sent_then_or_at_a_later_connect() {
    let (ftp, kept, site) = remembered(CertKind::SelfSigned);
    let prompt = CertAnswers::new(true);

    yes_first(&ftp, &kept, &site, &prompt);

    assert!(
        prompt.asked.lock().expect("questions")[0].has_password,
        "the question is told that the saved password is forgotten"
    );
    assert_eq!(kept.passwords.stored(&site), None, "the keychain entry is gone");
    assert!(!has_password(&kept, &site), "the record says so with the certificate");
    assert_eq!(kept.passwords.calls(), ["delete"], "the password was not read");
    assert_eq!(ftp.server.password_attempts(), 0, "no password was sent");

    // A second connect with no answer: nothing is read, no password goes, it asks for one again, and nobody is asked
    // about the certificate again.
    let again = connect(&kept, &ftp, &site.id, None, false, &prompt).expect("an outcome");

    assert_asks(&again);
    assert_eq!(kept.passwords.calls(), ["delete"]);
    assert_eq!(ftp.server.password_attempts(), 0);
    assert_eq!(prompt.questions(), 1);

    // The password typed signs in and is kept again, with the certificate.
    let done = connect(&kept, &ftp, &site.id, Some(PASSWORD), true, &prompt).expect("an outcome");

    assert_connected(&done);
    assert_eq!(done.note.as_deref(), Some(SAVED));
    assert!(has_password(&kept, &site));
    assert_eq!(certificate_of(&kept, &site), Some(pin_of(&ftp).to_hex()));

    // From then on the certificate and the saved password go together, and nothing is asked.
    close(&ftp, done);

    let later = connect(&kept, &ftp, &site.id, None, false, &prompt).expect("an outcome");

    assert_connected(&later);
    assert_eq!(later.note, None);
    assert_eq!(prompt.questions(), 1);
    assert_eq!(kept.passwords.calls(), ["delete", "set", "get"]);
    assert_eq!(ftp.server.passwords(), [PASSWORD, PASSWORD]);
}

#[test]
fn a_saved_password_that_cannot_be_removed_keeps_the_record_and_the_certificate_is_not_trusted() {
    let (ftp, kept, site) = remembered(CertKind::SelfSigned);

    kept.passwords.set_mode(MemoryMode::Failing);

    let prompt = CertAnswers::new(true);
    let refused = connect(&kept, &ftp, &site.id, None, false, &prompt);

    assert_eq!(
        fixed(refused, &ftp, &kept),
        (IpcErrorCode::Forbidden, format!("{NOT_TRUSTED} {NOT_FORGOTTEN}"))
    );
    assert_eq!(prompt.questions(), 1);
    assert_eq!(certificate_of(&kept, &site), None, "no certificate was written");
    assert!(has_password(&kept, &site), "the record is as it was");
    assert_eq!(ftp.server.password_attempts(), 0);

    // The keychain works again: the same question, and the password goes with the certificate.
    kept.passwords.set_mode(MemoryMode::Working);
    yes_first(&ftp, &kept, &site, &prompt);

    assert_eq!(kept.passwords.stored(&site), None);
    assert!(!has_password(&kept, &site));
}

#[test]
fn a_connection_without_a_saved_password_touches_no_keychain_when_trusted() {
    let (ftp, kept, site) = ftps(CertKind::SelfSigned);
    let prompt = CertAnswers::new(true);

    yes_first(&ftp, &kept, &site, &prompt);

    assert!(kept.passwords.calls().is_empty());
}

/// What the page does to the record after a certificate could not be kept.
type Meanwhile = fn(&Kept, &SavedSite, &FtpFixture);

fn edit(kept: &Kept, site: &SavedSite, ftp: &FtpFixture, change: impl FnOnce(&mut SavedSiteInput)) {
    let mut edited = super::saved_ftp_tests::input(ftp, &site.name, site.protocol, false);

    edited.id = Some(site.id.clone());
    change(&mut edited);

    block_on(kept.saved.save(edited)).expect("saved");
}

/// The first connect of `site` is answered Yes while the folder of the record cannot be written to: the certificate is
/// trusted for that connect only, and the folder is writable again after.
#[cfg(unix)]
fn trusted_but_not_kept(ftp: &FtpFixture, kept: &Kept, site: &SavedSite, prompt: &std::sync::Arc<CertAnswers>) {
    let done = connect(kept, ftp, &site.id, None, false, prompt).expect("an outcome");

    unlock(kept);

    assert_asks(&done);
    assert_eq!(done.note.as_deref(), Some(NOT_KEPT));
    assert_eq!(certificate_of(kept, site), None);
}

#[cfg(unix)]
fn unlock(kept: &Kept) {
    use std::os::unix::fs::PermissionsExt;

    std::fs::set_permissions(kept.config.path(), std::fs::Permissions::from_mode(0o700)).expect("writable");
}

#[cfg(unix)]
fn locked(kept: &Kept) -> std::sync::Arc<CertAnswers> {
    use std::os::unix::fs::PermissionsExt;

    use std::sync::atomic::{AtomicBool, Ordering};

    let folder = kept.config.path().to_owned();
    let first = AtomicBool::new(true);

    // Only the first question finds the folder read-only.
    CertAnswers::doing(
        true,
        Some(Box::new(move || {
            if first.swap(false, Ordering::Relaxed) {
                std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o500)).expect("read-only");
            }
        })),
    )
}

#[cfg(unix)]
#[test]
fn the_password_typed_after_a_certificate_that_could_not_be_kept_signs_in_under_it_once() {
    let (ftp, kept, site) = ftps(CertKind::SelfSigned);
    let prompt = locked(&kept);

    trusted_but_not_kept(&ftp, &kept, &site, &prompt);

    // The wrong password asks again, and the certificate is still the one that was trusted.
    let wrong = connect(&kept, &ftp, &site.id, Some("wrong"), false, &prompt).expect("an outcome");

    assert!(
        matches!(wrong.outcome, ConnectOutcome::SecretNeeded { wrong: true, .. }),
        "{wrong:?}"
    );

    let done = connect(&kept, &ftp, &site.id, Some(PASSWORD), false, &prompt).expect("an outcome");

    assert_connected(&done);
    assert_eq!(done.site.clone().expect("record").certificate, None, "nothing is kept");
    assert_eq!(prompt.questions(), 1);

    // While it is open under that certificate, another answered connect is refused (see the pool); closed, and with the
    // certificate used up, the next one is refused as before, without a question.
    let open = connect(&kept, &ftp, &site.id, Some(PASSWORD), false, &prompt);

    assert_eq!(fixed(open, &ftp, &kept).0, IpcErrorCode::Forbidden);

    close(&ftp, done);

    let refused = connect(&kept, &ftp, &site.id, Some(PASSWORD), false, &prompt);

    assert_eq!(
        fixed(refused, &ftp, &kept),
        (IpcErrorCode::Forbidden, NOT_TRUSTED.to_owned())
    );
    assert_eq!(prompt.questions(), 1);
}

#[cfg(unix)]
#[test]
fn a_certificate_that_could_not_be_kept_is_not_used_after_the_record_is_changed_or_forgotten() {
    let cases: [(&str, Meanwhile); 3] = [
        ("edited", |kept, site, ftp| {
            edit(kept, site, ftp, |edited| edited.name = "Renamed".to_owned());
        }),
        ("edited elsewhere and back", |kept, site, ftp| {
            edit(kept, site, ftp, |edited| edited.user = Some("me2".to_owned()));
            edit(kept, site, ftp, |_| {});
        }),
        ("forgotten", |kept, site, _| {
            block_on(kept.saved.forget(site.id.clone())).expect("forgotten");
        }),
    ];

    for (what, change) in cases {
        let (ftp, kept, site) = ftps(CertKind::SelfSigned);
        let prompt = locked(&kept);

        trusted_but_not_kept(&ftp, &kept, &site, &prompt);
        change(&kept, &site, &ftp);

        let refused = connect(&kept, &ftp, &site.id, Some(PASSWORD), false, &prompt);

        assert!(refused.is_err(), "{what}");
        assert_eq!(ftp.server.password_attempts(), 0, "{what}");
        assert_eq!(prompt.questions(), 1, "{what}");
    }
}

#[cfg(unix)]
#[test]
fn a_certificate_that_could_not_be_kept_is_replaced_when_another_is_trusted() {
    let (ftp, kept, site) = ftps(CertKind::SelfSigned);
    let prompt = locked(&kept);

    trusted_but_not_kept(&ftp, &kept, &site, &prompt);

    // Asked again (no answer): the user trusts this one, and it is kept this time; the one in memory is gone.
    let again = connect(&kept, &ftp, &site.id, None, false, &prompt).expect("an outcome");

    assert_asks(&again);
    assert_eq!(again.note.as_deref(), Some(TRUSTED));
    assert_eq!(certificate_of(&kept, &site), Some(pin_of(&ftp).to_hex()));
    assert_eq!(prompt.questions(), 2);
}
