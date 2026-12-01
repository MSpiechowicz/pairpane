//! Tests of connecting to an FTP or FTPS server in this process, through the command's own path (`Remotes::connect`): a
//! certificate that this computer does not trust is refused with no password sent, a plain FTP server asks for the password
//! and then connects, and no error tells the page where it went or what the password was. Nothing here reaches the network.

use pairpane_core::model::{ConnectOutcome, ConnectTarget, IpcErrorCode, RemoteProtocol, SecretKind, SiteId};
use pairpane_remote::test_server::ftp::{CertKind, FtpSettings, FtpTestServer, Tls, USER};
use tauri::async_runtime::block_on;
use tempfile::TempDir;

use super::fixtures::{Answers, assert_asked_twice, pool_in};
use super::*;
use crate::error::CommandResult;

/// The password the server accepts.
pub(in crate::commands) const PASSWORD: &str = "correct horse";

/// An FTP server and the remote state whose pool has its home in a temporary folder.
pub(in crate::commands) struct FtpFixture {
    _home: TempDir,
    pub(in crate::commands) server: FtpTestServer,
    pub(in crate::commands) remotes: Remotes,
    protocol: RemoteProtocol,
}

impl FtpFixture {
    /// A server that speaks `tls` with a certificate of `cert`, and a client that connects as `protocol`.
    pub(in crate::commands) fn new(protocol: RemoteProtocol, tls: Tls, cert: CertKind) -> Self {
        Self::with(
            protocol,
            FtpSettings {
                tls,
                password: Some(PASSWORD.to_owned()),
                cert,
                chmod: true,
            },
        )
    }

    /// A server of the `settings` (see `FtpSettings`), and a client that connects as `protocol`.
    pub(in crate::commands) fn with(protocol: RemoteProtocol, settings: FtpSettings) -> Self {
        let home = tempfile::tempdir().expect("temp home");
        let pool = pool_in(home.path(), None);
        let server = FtpTestServer::start(settings);

        Self {
            _home: home,
            server,
            remotes: Remotes::with(pool),
            protocol,
        }
    }

    pub(in crate::commands) fn target(&self) -> ConnectTarget {
        ConnectTarget {
            host: self.server.host().to_owned(),
            port: Some(self.server.port()),
            user: Some(USER.to_owned()),
            key_file: None,
            protocol: self.protocol,
        }
    }

    /// `remote_connect` with `password` (when there is one) as the answer to a question for the password.
    pub(in crate::commands) fn connect(&self, password: Option<&str>) -> CommandResult<ConnectOutcome> {
        block_on(self.remotes.connect(
            self.target(),
            password.map(str::to_owned),
            password.map(|_| SecretKind::Password),
            Answers::new(true),
        ))
    }

    /// A connected site, as the password makes one.
    pub(in crate::commands) fn site(&self) -> SiteId {
        match self.connect(None).expect("an outcome") {
            ConnectOutcome::SecretNeeded { .. } => {}
            other => panic!("expected the question first, got {other:?}"),
        }

        match self.connect(Some(PASSWORD)).expect("connected") {
            ConnectOutcome::Connected { site, .. } => site,
            other => panic!("expected a connection, got {other:?}"),
        }
    }

    /// The pool trusts the authority of the server's certificate (and nothing else) for the sites connected from now on.
    pub(in crate::commands) fn trust_root(&self) {
        self.remotes
            .pool()
            .expect("a pool")
            .trust_test_root(&self.server.ca_der());
    }

    /// Sites connected from now on take the server not to list the features `names` (`MLST`, `EPSV`, `UTF8`).
    pub(in crate::commands) fn hide(&self, names: &[&str]) {
        self.remotes.pool().expect("a pool").hide_ftp_features(names);
    }

    /// Asks the pool to take the password as the answer to a question that was not asked (the certificate is refused before
    /// the server is asked for the user, so no question comes first), so that the test can see that none was sent.
    fn assume_asked(&self) {
        self.remotes
            .pool()
            .expect("a pool")
            .assume_asked(&self.target(), SecretKind::Password);
    }
}

/// An error tells the page neither where it went nor who it was or what the password was.
fn assert_fixed(error: &CommandError, fixture: &FtpFixture) {
    let text = serde_json::to_string(error).expect("serializable");
    let root = fixture.server.root().to_string_lossy().into_owned();

    for secret in [
        "127.0.0.1",
        &fixture.server.port().to_string(),
        PASSWORD,
        "me@",
        root.as_str(),
    ] {
        assert!(!text.contains(secret), "{text} holds {secret:?}");
    }
}

#[test]
fn a_certificate_this_computer_does_not_trust_is_forbidden_and_no_password_is_sent() {
    let fixture = FtpFixture::new(RemoteProtocol::Ftps, Tls::Required, CertKind::Trusted);
    fixture.assume_asked();

    // The authority of the server's certificate is not in the system's store (and the pool was told of no test root).
    let error = fixture.connect(Some(PASSWORD)).expect_err("refused");

    assert_eq!(error.code(), IpcErrorCode::Forbidden);
    assert_eq!(
        serde_json::to_value(&error).expect("serializable")["message"],
        "the server's certificate is not trusted by this computer"
    );
    assert_fixed(&error, &fixture);
    assert_eq!(fixture.server.password_attempts(), 0, "the password was not sent");
    assert!(fixture.server.passwords().is_empty());

    // Without a password it is refused the same way: the question about one comes after the secure connection.
    let again = fixture.connect(None).expect_err("refused");

    assert_eq!(again.code(), IpcErrorCode::Forbidden);
    assert_eq!(fixture.server.password_attempts(), 0);
}

#[test]
fn an_ftps_server_whose_authority_is_trusted_asks_for_the_password_and_connects() {
    let fixture = FtpFixture::new(RemoteProtocol::Ftps, Tls::Required, CertKind::Trusted);

    fixture.trust_root();

    let first = fixture.connect(None).expect("an outcome");
    let connected = fixture.connect(Some(PASSWORD)).expect("an outcome");

    assert!(matches!(first, ConnectOutcome::SecretNeeded { .. }), "{first:?}");
    assert!(
        matches!(&connected, ConnectOutcome::Connected { label, .. }
            if *label == format!("ftps://me@127.0.0.1:{}", fixture.server.port())),
        "{connected:?}"
    );
    assert_eq!(fixture.server.passwords(), [PASSWORD]);
}

#[test]
fn plain_ftp_asks_for_the_password_and_then_connects_under_its_own_label() {
    let fixture = FtpFixture::new(RemoteProtocol::Ftp, Tls::Off, CertKind::Trusted);

    let first = fixture.connect(None).expect("an outcome");
    let wrong = fixture.connect(Some("not it")).expect("an outcome");
    let connected = fixture.connect(Some(PASSWORD)).expect("an outcome");

    assert_asked_twice(&first, &wrong);

    let ConnectOutcome::Connected { label, home, .. } = connected else {
        panic!("expected a connection, got {connected:?}");
    };

    assert_eq!(label, format!("ftp://me@127.0.0.1:{}", fixture.server.port()));
    assert_eq!(home, "/");
}

#[test]
fn a_target_that_is_not_valid_and_a_closed_port_tell_the_page_nothing_of_the_server() {
    let fixture = FtpFixture::new(RemoteProtocol::Ftp, Tls::Off, CertKind::Trusted);

    // A key file belongs to SFTP only.
    let refused = block_on(fixture.remotes.connect(
        ConnectTarget {
            key_file: Some("/home/me/.ssh/id".to_owned()),
            ..fixture.target()
        },
        None,
        None,
        Answers::new(true),
    ))
    .expect_err("refused");

    assert_eq!(refused.code(), IpcErrorCode::InvalidInput);
    assert_fixed(&refused, &fixture);

    // Nothing is listening where a closed port was: the failure is the pool's text, with no address in it.
    let port = {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("a port");
        listener.local_addr().expect("an address").port()
    };
    let unreachable = block_on(fixture.remotes.connect(
        ConnectTarget {
            port: Some(port),
            ..fixture.target()
        },
        None,
        None,
        Answers::new(true),
    ))
    .expect_err("refused");
    let text = serde_json::to_string(&unreachable).expect("serializable");

    assert!(
        !text.contains("127.0.0.1") && !text.contains(&port.to_string()),
        "{text}"
    );
}
