//! End-to-end tests of FTP and FTPS: a [`Pool`] against the in-process FTP server (`libunftp` over a temporary folder) or a
//! scripted one, with every file it reads below a temporary home.
//!
//! What the tests share is here: a client (a pool and a prompt it never needs), a server and a client together, and the
//! check that an error never says where it went, who signed in, what the password was, what the server said or where the
//! server keeps its files.

mod browse;
mod change;
mod change_script;
mod connect;
mod download;
mod ending;
mod hostile;
mod jobs;
mod lost;
mod moves;
mod no_size;
mod plain;
mod realpath;
mod room;
mod save;
mod tls;
mod trickle;
mod upload;
mod upload_hostile;
#[cfg(unix)]
mod upload_known;
#[cfg(unix)]
mod upload_private;
mod upload_site;
mod writer;

use std::io;
use std::ops::Deref;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use pairpane_core::archive::Password;
use pairpane_core::model::{ConnectOutcome, ConnectTarget, RemoteProtocol, SecretKind};
use pairpane_core::vfs::{RemoteEntry, RemoteFs, RemoteKind};
use tempfile::TempDir;

use super::{Prompt, path, quick};
use crate::test_server::ftp::{FtpSettings, FtpTestServer, HOST, Tls};
use crate::{AgentSource, Pool, PoolConfig, Secret, Timeouts};

/// The password of the test server.
pub(super) const PASSWORD: &str = "correct horse";

/// The user the tests sign in as: a name no fixed text of the client could hold by chance (the server takes every name
/// that begins with `me`).
pub(super) const USER: &str = "meftpuser";

/// What a scripted server adds to the end of every reply it sends: it must never come back in an error.
pub(super) const SENTINEL: &str = "SENTINEL-4f9c1e";

/// A pool with a temporary home and nothing of the user's: no OpenSSH, no agent.
pub(super) struct Client {
    pub(super) pool: Pool,
    prompt: Arc<Prompt>,
    _home: TempDir,
}

impl Client {
    pub(super) fn new() -> Self {
        Self::with(quick())
    }

    pub(super) fn with(timeouts: Timeouts) -> Self {
        let home = tempfile::tempdir().expect("temp home");
        let pool = Pool::new(PoolConfig {
            home: home.path().to_owned(),
            system_known_hosts: Some(home.path().join("system_known_hosts")),
            ssh_program: None,
            search_ssh: false,
            ssh_config_file: None,
            agent: AgentSource::None,
            default_user: None,
            timeouts,
        })
        .expect("a pool");

        Self {
            pool,
            prompt: Prompt::new(true),
            _home: home,
        }
    }

    /// The target `protocol` on the port of a server on this machine.
    pub(super) fn target(protocol: RemoteProtocol, port: u16) -> ConnectTarget {
        ConnectTarget {
            host: HOST.to_owned(),
            port: Some(port),
            user: Some(USER.to_owned()),
            key_file: None,
            protocol,
        }
    }

    /// Connects to `target`, giving `password` as the answer to a question for it (which the test did not wait for: the
    /// pool is told it was asked).
    pub(super) fn connect_target(&self, target: &ConnectTarget, password: Option<&str>) -> io::Result<ConnectOutcome> {
        if password.is_some() {
            self.pool.assume_asked(target, SecretKind::Password);
        }

        let secret = password.map(|text| Secret {
            kind: SecretKind::Password,
            value: Password::new(text.to_owned()),
        });

        self.pool.connect(target, secret, self.prompt.clone())
    }

    /// Connects to `target` giving `password` as an answer without a question having been asked for it.
    pub(super) fn answer_unasked(&self, target: &ConnectTarget, password: &str) -> io::Result<ConnectOutcome> {
        let secret = Secret {
            kind: SecretKind::Password,
            value: Password::new(password.to_owned()),
        };

        self.pool.connect(target, Some(secret), self.prompt.clone())
    }

    pub(super) fn connect_to(
        &self,
        protocol: RemoteProtocol,
        port: u16,
        password: Option<&str>,
    ) -> io::Result<ConnectOutcome> {
        self.connect_target(&Self::target(protocol, port), password)
    }

    /// Connects with the right password and gives the files of the site.
    pub(super) fn fs_on(&self, protocol: RemoteProtocol, port: u16) -> Arc<dyn RemoteFs> {
        match self.connect_to(protocol, port, Some(PASSWORD)).expect("connected") {
            ConnectOutcome::Connected { site, .. } => self.pool.fs(site).expect("a site"),
            other => panic!("expected a connection, got {other:?}"),
        }
    }
}

/// An FTP server of the tests with a client for it.
pub(super) struct Ftp {
    pub(super) server: FtpTestServer,
    client: Client,
}

impl Deref for Ftp {
    type Target = Client;

    fn deref(&self) -> &Client {
        &self.client
    }
}

impl Ftp {
    /// A server with these settings, whose certificates the client trusts.
    pub(super) fn new(settings: FtpSettings) -> Self {
        let ftp = Self::untrusting(settings);

        ftp.pool.trust_test_root(&ftp.server.ca_der());

        ftp
    }

    /// The same, for a client that trusts no certificate of the test: the system's own store judges.
    pub(super) fn untrusting(settings: FtpSettings) -> Self {
        Self {
            server: FtpTestServer::start(settings),
            client: Client::new(),
        }
    }

    /// A server that offers TLS, or speaks no other.
    pub(super) fn with_tls(tls: Tls) -> Self {
        Self::new(FtpSettings {
            tls,
            ..FtpSettings::default()
        })
    }

    pub(super) fn offered() -> Self {
        Self::with_tls(Tls::Offered)
    }

    pub(super) fn target_for(&self, protocol: RemoteProtocol) -> ConnectTarget {
        Client::target(protocol, self.server.port())
    }

    pub(super) fn connect(&self, protocol: RemoteProtocol, password: Option<&str>) -> io::Result<ConnectOutcome> {
        self.connect_to(protocol, self.server.port(), password)
    }

    /// Connects with the right password and gives the files of the site.
    pub(super) fn fs(&self, protocol: RemoteProtocol) -> Arc<dyn RemoteFs> {
        self.fs_on(protocol, self.server.port())
    }

    /// The error says nothing of the server's files either.
    pub(super) fn assert_clean(&self, error: &io::Error) {
        assert_clean(error, self.server.port(), &[&self.server.root().display().to_string()]);
    }
}

/// An error never says where it went, who signed in, what the password was, what a scripted server said (`SENTINEL`), nor
/// any of `more` (a path, an address a server named).
pub(super) fn assert_clean(error: &io::Error, port: u16, more: &[&str]) {
    let text = error.to_string();

    for secret in [HOST, "localhost", &port.to_string(), USER, PASSWORD, SENTINEL]
        .into_iter()
        .chain(more.iter().copied())
    {
        assert!(!text.contains(secret), "{text:?} holds {secret:?}");
    }
}

/// The entries of `dir`, by name.
pub(super) fn list(fs: &dyn RemoteFs, dir: &str) -> Vec<RemoteEntry> {
    let mut entries = fs.read_dir(&path(dir), &AtomicBool::new(false)).expect("listed");

    entries.sort_by(|a, b| a.name.cmp(&b.name));

    entries
}

/// The names in `dir`, sorted.
pub(super) fn names(fs: &dyn RemoteFs, dir: &str) -> Vec<String> {
    list(fs, dir).into_iter().map(|entry| entry.name).collect()
}

/// What the entries are, by name and kind.
pub(super) fn kinds(entries: &[RemoteEntry]) -> Vec<(&str, RemoteKind)> {
    entries
        .iter()
        .map(|entry| (entry.name.as_str(), entry.meta.kind))
        .collect()
}

/// The error of listing `dir`.
pub(super) fn list_error(fs: &dyn RemoteFs, dir: &str) -> io::Error {
    fs.read_dir(&path(dir), &AtomicBool::new(false)).expect_err("a failure")
}

/// The whole file `name`, read through `fs`.
pub(super) fn read_file(fs: &dyn RemoteFs, name: &str) -> io::Result<Vec<u8>> {
    let mut reader = fs.open_read(&path(name))?;
    let cancel = AtomicBool::new(false);
    let mut buffer = vec![0; 8192];
    let mut content = Vec::new();

    loop {
        match reader.read(&mut buffer, &cancel)? {
            0 => return Ok(content),
            count => content.extend_from_slice(&buffer[..count]),
        }
    }
}
