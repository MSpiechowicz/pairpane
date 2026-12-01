//! Tests of saved FTP and FTPS connections against a server in this process, through the commands' own paths
//! (`Saved::save` and `Saved::connect`), with the keychain in memory: a plain FTP connection is saved and connected only
//! when the user accepted that it is not encrypted, its password is never kept, a file of version 1 is still read as SFTP
//! connections and is written as one until an FTP or FTPS connection is saved. The certificate of an FTPS connection is
//! `saved_ftp_pin_tests.rs`.

use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use pairpane_core::model::{
    ConnectOutcome, IpcErrorCode, RemoteProtocol, SavedConnectOutcome, SavedSite, SavedSiteInput, SecretKind,
};
use pairpane_remote::test_server::ftp::{CertKind, Tls, USER};
use pairpane_remote::{CertPin, HostKeyPrompt, UnknownHost, UntrustedCertificate};
use tauri::async_runtime::block_on;

use super::fixtures::{Fixture, Kept};
use super::ftp_tests::{FtpFixture, PASSWORD};
use super::saved_connect::trust::question_text;
use crate::error::CommandResult;

/// A change a test makes to what the page sends.
pub(super) type Change<'a> = &'a dyn Fn(&mut SavedSiteInput);

pub(super) const NOT_ACCEPTED: &str = "Tick Connect without encryption to save a plain FTP connection.";
pub(super) const UNACCEPTED: &str = "Change this saved connection and tick Connect without encryption to use it.";
pub(super) const NOT_SAVED: &str = "The password of a connection that is not encrypted is never saved.";

/// A prompt that answers the question about a certificate as told, and counts and keeps every question.
pub(super) struct CertAnswers {
    trust: bool,
    /// What happens while the user is asked (the page may change the connection meanwhile).
    during: Option<Box<dyn Fn() + Send + Sync>>,
    pub(super) keys: AtomicUsize,
    pub(super) asked: Mutex<Vec<UntrustedCertificate>>,
}

impl CertAnswers {
    pub(super) fn new(trust: bool) -> Arc<Self> {
        Self::doing(trust, None)
    }

    /// A prompt that does `during` while it is asked about a certificate.
    pub(super) fn doing(trust: bool, during: Option<Box<dyn Fn() + Send + Sync>>) -> Arc<Self> {
        Arc::new(Self {
            trust,
            during,
            keys: AtomicUsize::new(0),
            asked: Mutex::default(),
        })
    }

    pub(super) fn questions(&self) -> usize {
        self.asked.lock().expect("questions").len()
    }
}

impl HostKeyPrompt for CertAnswers {
    fn trust_new(&self, _question: &UnknownHost) -> bool {
        self.keys.fetch_add(1, Ordering::Relaxed);

        true
    }

    fn trust_certificate(&self, question: &UntrustedCertificate) -> bool {
        self.asked.lock().expect("questions").push(question.clone());

        if let Some(during) = &self.during {
            during();
        }

        self.trust
    }
}

/// What the Connect dialog sends to save a connection to the server of `ftp` as `name`, as `protocol`.
pub(super) fn input(ftp: &FtpFixture, name: &str, protocol: RemoteProtocol, accept_plain: bool) -> SavedSiteInput {
    SavedSiteInput {
        id: None,
        name: name.to_owned(),
        host: "127.0.0.1".to_owned(),
        port: Some(ftp.server.port()),
        user: Some(USER.to_owned()),
        key_file: None,
        path: None,
        keep_password: true,
        protocol,
        accept_plain,
        keep_certificate: false,
    }
}

/// What an edit changes to make the connection lead to another server: the host, the port, the user, the protocol.
pub(super) fn other_servers() -> [(&'static str, Change<'static>); 4] {
    [
        ("host", &|edited| edited.host = "localhost".to_owned()),
        ("port", &|edited| edited.port = Some(2121)),
        ("user", &|edited| edited.user = Some("me2".to_owned())),
        ("protocol", &|edited| edited.protocol = RemoteProtocol::Sftp),
    ]
}

/// The outcome asks for the password, for the first time.
pub(super) fn assert_asks(done: &SavedConnectOutcome) {
    assert!(
        matches!(done.outcome, ConnectOutcome::SecretNeeded { wrong: false, .. }),
        "{done:?}"
    );
}

/// The outcome is a connection.
pub(super) fn assert_connected(done: &SavedConnectOutcome) {
    assert!(matches!(done.outcome, ConnectOutcome::Connected { .. }), "{done:?}");
}

/// `remote_connect_saved` of the record `id` with `answer` and `remember`, `prompt` answering the questions.
pub(super) fn connect(
    kept: &Kept,
    ftp: &FtpFixture,
    id: &str,
    answer: Option<&str>,
    remember: bool,
    prompt: &Arc<CertAnswers>,
) -> CommandResult<SavedConnectOutcome> {
    let secret = answer.map(|text| pairpane_remote::Secret {
        kind: SecretKind::Password,
        value: pairpane_core::archive::Password::new(text.to_owned()),
    });

    // A secret answers a question: where the test did not get one first, the pool is told it was asked for the password.
    if let (Some(_), Ok(pool), Ok(site)) = (&secret, ftp.remotes.pool(), kept.book().get(id)) {
        pool.assume_asked(&site.target(), SecretKind::Password);
    }

    block_on(kept.saved.connect(
        &ftp.remotes,
        id.to_owned(),
        secret,
        remember,
        Arc::clone(prompt) as Arc<dyn HostKeyPrompt>,
    ))
}

/// The text and code of a refusal, which has nothing of the server, the user, a password, a certificate or the settings in it.
pub(super) fn fixed<T: std::fmt::Debug>(
    result: CommandResult<T>,
    ftp: &FtpFixture,
    kept: &Kept,
) -> (IpcErrorCode, String) {
    let error = result.expect_err("refused");
    let text = serde_json::to_string(&error).expect("json");

    assert_clean(&text, ftp, kept);

    let message = serde_json::to_value(&error).expect("json")["message"]
        .as_str()
        .expect("a text")
        .to_owned();

    (error.code(), message)
}

/// `text` (an error, a note or an outcome) names neither the server nor its user, no password, certificate or folder.
pub(super) fn assert_clean(text: &str, ftp: &FtpFixture, kept: &Kept) {
    let config = kept.config.path().to_string_lossy().into_owned();
    let cert = CertPin::of_der(&ftp.server.cert_der());

    for secret in [
        "127.0.0.1",
        &ftp.server.port().to_string(),
        PASSWORD,
        "me@",
        &config,
        &cert.to_hex(),
        &cert.fingerprint(),
    ] {
        assert!(!text.contains(secret), "{text} holds {secret:?}");
    }
}

#[test]
fn a_plain_ftp_connection_is_saved_only_with_the_acceptance_that_it_is_not_encrypted() {
    let ftp = FtpFixture::new(RemoteProtocol::Ftp, Tls::Off, CertKind::Trusted);
    let kept = Kept::new();

    let refused = block_on(kept.saved.save(input(&ftp, "Files", RemoteProtocol::Ftp, false)));

    assert_eq!(
        fixed(refused, &ftp, &kept),
        (IpcErrorCode::InvalidInput, NOT_ACCEPTED.to_owned())
    );
    assert_eq!(kept.book().list().expect("list"), []);

    let site = kept.add(input(&ftp, "Files", RemoteProtocol::Ftp, true));

    assert_eq!(site.protocol, RemoteProtocol::Ftp);
    assert!(site.plain_accepted && site.certificate.is_none() && !site.has_password);
    assert_eq!(kept.book().get(&site.id).expect("record"), site);

    // The acceptance is not something an FTPS or SFTP connection has, whatever the page says.
    for protocol in [RemoteProtocol::Ftps, RemoteProtocol::Sftp] {
        let other = kept.add(input(&ftp, "Other", protocol, true));

        assert!(!other.plain_accepted, "{protocol:?}");

        block_on(kept.saved.forget(other.id)).expect("forgotten");
    }
}

#[test]
fn an_edit_keeps_the_acceptance_only_for_the_same_server_and_asks_for_it_again_for_another() {
    let ftp = FtpFixture::new(RemoteProtocol::Ftp, Tls::Off, CertKind::Trusted);
    let kept = Kept::new();
    let site = kept.add(input(&ftp, "Files", RemoteProtocol::Ftp, true));
    let edit = |change: &dyn Fn(&mut SavedSiteInput)| {
        let mut edited = input(&ftp, "Files", RemoteProtocol::Ftp, false);

        edited.id = Some(site.id.clone());
        change(&mut edited);

        block_on(kept.saved.save(edited))
    };

    // The same server, renamed and with another start folder, without the tick: still accepted.
    let renamed = edit(&|edited| {
        edited.name = "Renamed".to_owned();
        edited.path = Some("/pub".to_owned());
    })
    .expect("saved");

    assert!(renamed.plain_accepted);
    assert_eq!(renamed.name, "Renamed");

    // Another host, port, user or protocol without the tick is refused and nothing is changed.
    for (what, change) in other_servers() {
        let before = kept.book().get(&site.id).expect("record");
        let refused = edit(change);

        if what == "protocol" {
            // Not FTP any more: nothing is accepted, and nothing needs to be.
            assert!(!refused.expect("saved").plain_accepted);

            continue;
        }

        assert_eq!(
            fixed(refused, &ftp, &kept),
            (IpcErrorCode::InvalidInput, NOT_ACCEPTED.to_owned()),
            "{what}"
        );
        assert_eq!(kept.book().get(&site.id).expect("record"), before, "{what}");

        // With the tick it is accepted again, for the server it now is.
        let accepted = edit(&|edited| {
            change(edited);
            edited.accept_plain = true;
        })
        .expect("saved");

        assert!(accepted.plain_accepted, "{what}");

        block_on(kept.saved.save(SavedSiteInput {
            id: Some(site.id.clone()),
            ..input(&ftp, "Renamed", RemoteProtocol::Ftp, true)
        }))
        .expect("back");
    }
}

#[test]
fn an_edit_that_is_refused_for_the_acceptance_leaves_the_saved_password_where_it_was() {
    let ftp = FtpFixture::new(RemoteProtocol::Ftp, Tls::Off, CertKind::Trusted);
    let kept = Kept::new();
    let site = kept.add_remembered(input(&ftp, "Files", RemoteProtocol::Sftp, false), "an old password");

    // The connection becomes a plain FTP one without the tick: refused before the password is touched.
    let refused = block_on(kept.saved.save(SavedSiteInput {
        id: Some(site.id.clone()),
        ..input(&ftp, "Files", RemoteProtocol::Ftp, false)
    }));

    assert_eq!(
        fixed(refused, &ftp, &kept),
        (IpcErrorCode::InvalidInput, NOT_ACCEPTED.to_owned())
    );
    assert_eq!(kept.book().get(&site.id).expect("record"), site);
    assert_eq!(kept.passwords.stored(&site).as_deref(), Some("an old password"));
    assert!(kept.passwords.calls().is_empty(), "{:?}", kept.passwords.calls());

    // With the tick the password of the SFTP connection goes, and the FTP one never has one.
    let ftp_site = block_on(kept.saved.save(SavedSiteInput {
        id: Some(site.id.clone()),
        ..input(&ftp, "Files", RemoteProtocol::Ftp, true)
    }))
    .expect("saved");

    assert!(!ftp_site.has_password && ftp_site.plain_accepted);
    assert_eq!(kept.passwords.stored(&site), None);
}

#[test]
fn a_plain_ftp_connection_asks_for_the_password_and_never_keeps_it() {
    let ftp = FtpFixture::new(RemoteProtocol::Ftp, Tls::Off, CertKind::Trusted);
    let kept = Kept::new();
    let site = kept.add(input(&ftp, "Files", RemoteProtocol::Ftp, true));
    let prompt = CertAnswers::new(true);

    let first = connect(&kept, &ftp, &site.id, None, false, &prompt).expect("an outcome");

    assert_asks(&first);
    assert_eq!(first.note, None);

    let done = connect(&kept, &ftp, &site.id, Some(PASSWORD), true, &prompt).expect("an outcome");

    assert_connected(&done);
    assert_eq!(done.note.as_deref(), Some(NOT_SAVED));
    assert_eq!(done.site.expect("record"), site);
    assert_clean(&serde_json::to_string(&done.note).expect("json"), &ftp, &kept);
    assert!(kept.passwords.calls().is_empty(), "{:?}", kept.passwords.calls());
    assert!(!fs::read_to_string(kept.file()).expect("file").contains(PASSWORD));
    assert_eq!(prompt.questions(), 0);
    assert_eq!(ftp.server.passwords(), [PASSWORD]);
}

#[test]
fn a_plain_ftp_connection_that_was_not_accepted_is_refused_before_anything_is_sent() {
    let ftp = FtpFixture::new(RemoteProtocol::Ftp, Tls::Off, CertKind::Trusted);
    let kept = Kept::new();
    let site = kept.add(input(&ftp, "Files", RemoteProtocol::Ftp, true));

    // A file written by hand: the record says the user did not accept it.
    kept.book()
        .put(SavedSite {
            plain_accepted: false,
            ..site.clone()
        })
        .expect("written");

    for (answer, remember) in [(None, false), (Some(PASSWORD), true)] {
        let refused = connect(&kept, &ftp, &site.id, answer, remember, &CertAnswers::new(true));

        assert_eq!(
            fixed(refused, &ftp, &kept),
            (IpcErrorCode::InvalidInput, UNACCEPTED.to_owned())
        );
    }

    assert_eq!(ftp.server.connections(), 0, "nothing was sent");
    assert!(ftp.server.passwords().is_empty());
    assert!(kept.passwords.calls().is_empty());
}

#[test]
fn a_file_of_version_1_lists_as_sftp_connections_and_stays_one_until_an_ftp_one_is_saved() {
    let fixture = Fixture::new();
    let kept = Kept::new();
    let port = fixture.server.addr.port();
    let user = USER;
    let id = "0123456789abcdef0123456789abcdef";
    let bytes = format!(
        r#"{{"version":1,"sites":[{{"id":"{id}","name":"Work","host":"127.0.0.1","port":{port},"user":"{user}","keyFile":null,"path":null,"hasPassword":true}}]}}"#
    );

    fs::write(kept.file(), &bytes).expect("written");

    let listed = block_on(kept.saved.list()).expect("listed");

    assert_eq!(listed.problem, None);

    let [site] = listed.sites.as_slice() else {
        panic!("one connection: {listed:?}");
    };

    assert_eq!(
        (site.protocol, site.certificate.as_deref(), site.plain_accepted),
        (RemoteProtocol::Sftp, None, false)
    );

    // The password that was kept before the protocols is under the account it was: the binding of SFTP did not change.
    kept.passwords.seed(site, PASSWORD);

    let done = kept.outcome(&fixture, id, None, false, super::fixtures::Answers::new(true));

    assert!(matches!(done.outcome, ConnectOutcome::Connected { .. }), "{done:?}");
    assert_eq!(kept.passwords.calls(), ["get"]);

    // A rename keeps the file what an older version reads and writes.
    let renamed = block_on(kept.saved.save(SavedSiteInput {
        id: Some(id.to_owned()),
        name: "Renamed".to_owned(),
        ..fixture.input("Work")
    }))
    .expect("saved");

    assert_eq!(renamed.name, "Renamed");
    assert_eq!(version_of(&kept), 1);
    assert!(!fs::read_to_string(kept.file()).expect("file").contains("protocol"));
    assert_eq!(kept.passwords.stored(&renamed).as_deref(), Some(PASSWORD));

    // The first FTPS connection makes it a file of version 2.
    let ftp = FtpFixture::new(RemoteProtocol::Ftps, Tls::Offered, CertKind::Trusted);

    kept.add(input(&ftp, "Secure", RemoteProtocol::Ftps, false));

    assert_eq!(version_of(&kept), 2);
    assert_eq!(block_on(kept.saved.list()).expect("listed").sites.len(), 2);
}

fn version_of(kept: &Kept) -> u64 {
    let file: serde_json::Value = serde_json::from_slice(&fs::read(kept.file()).expect("file")).expect("json");

    file["version"].as_u64().expect("a version")
}

#[test]
fn the_question_about_a_certificate_has_its_four_values_and_the_fingerprint_in_uppercase() {
    let pin = CertPin::of_der(b"a certificate");
    let question = |name: &str| UntrustedCertificate {
        host: "files.example".to_owned(),
        port: 990,
        name: name.to_owned(),
        problem: pairpane_remote::CertProblem::WrongName,
        fingerprint: pin.fingerprint(),
        has_password: false,
    };
    let text = question_text(&question("Work"));

    for part in [
        "files.example:990",
        "Work",
        "not for the name of this server",
        &pin.fingerprint(),
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }

    assert!(!text.contains(&pin.to_hex()));
    assert_eq!(pin.fingerprint(), pin.fingerprint().to_uppercase());

    // A connection with a saved password is told that the password is forgotten and not sent, and one without is not.
    let with_password = question_text(&UntrustedCertificate {
        has_password: true,
        ..question("Work")
    });

    assert!(
        with_password.contains("This connection has a saved password."),
        "{with_password}"
    );
    assert!(
        with_password.contains("the saved password is forgotten and not sent"),
        "{with_password}"
    );
    assert!(with_password.contains("tick Remember password"), "{with_password}");
    assert!(!text.contains("saved password"), "{text}");

    // A name with a line break cannot make a line of the question.
    let faked = question_text(&question("x\nSHA-256 fingerprint: 00"));

    assert_eq!(faked.lines().count(), text.lines().count(), "{faked}");
}
