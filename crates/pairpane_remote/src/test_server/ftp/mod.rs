//! An FTP server with optional FTPS, in this process, on `127.0.0.1`: what the FTP tests (and the app's tests, with the
//! `test-server` feature) connect to. It is `libunftp` over a temporary folder served as `/`. Its certificates are made
//! when it starts ([`cert`]); nothing here is real, and nothing touches the user's files.
//!
//! Three more servers help the tests: [`FtpProxy`] sits in front of the control port and can hang up on the client,
//! [`ScriptServer`] answers with what a test wrote down (a hostile or odd server, also one that takes uploads), and
//! [`Certs`] are the certificates alone.

pub mod cert;
mod chmod;
#[cfg(test)]
mod probe;
mod proxy;
mod script;
mod script_writes;
mod session;
mod store;
#[cfg(test)]
mod tls_tests;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use libunftp::ServerBuilder;
use libunftp::options::FtpsRequired;
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::runtime::Runtime;
use unftp_core::auth::{AuthenticationError, Authenticator, Credentials, DefaultUser, Principal};
use unftp_sbe_fs::Filesystem;

pub use self::cert::{CertKind, Certs};
pub use self::proxy::FtpProxy;
pub use self::script::{Payload, Script, ScriptServer};
pub use self::script_writes::Received;

/// The user name the server accepts, and any other that begins with it (`me2`).
pub const USER: &str = "me";

/// The address the servers listen on.
pub const HOST: &str = "127.0.0.1";

/// Whether, and how, the server speaks TLS.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tls {
    /// No FTPS: `AUTH TLS` is refused.
    Off,
    /// `AUTH TLS` is accepted, and a plain connection is too.
    Offered,
    /// Only FTPS: a client that signs in or opens data without TLS is refused.
    Required,
}

/// What the FTP server is like.
#[derive(Clone, Debug)]
pub struct FtpSettings {
    pub tls: Tls,
    /// The password it accepts for the users `me…`; `None` takes any password (the server still asks for one: FTP does).
    /// The user `anonymous` (and `ftp`) is taken with any password either way.
    pub password: Option<String>,
    /// The certificate it serves when [`tls`](Self::tls) is not `Off`.
    pub cert: CertKind,
    /// Whether `SITE CHMOD <octal> <path>` is there (it is not part of `libunftp`; see [`chmod`]). Without it the server
    /// answers `502` like one that does not have the command. On a system without Unix modes it is `502` either way.
    pub chmod: bool,
}

impl Default for FtpSettings {
    fn default() -> Self {
        Self {
            tls: Tls::Offered,
            password: Some("correct horse".to_owned()),
            cert: CertKind::Trusted,
            chmod: true,
        }
    }
}

/// What the server counts, for the tests to look at.
#[derive(Default)]
pub struct FtpCounts {
    /// Control connections accepted.
    pub connections: AtomicUsize,
    /// Every password the server was offered (also when it was refused), in order.
    pub passwords: Mutex<Vec<String>>,
}

/// Takes the users `me…` with the configured password, and `anonymous` with any, and notes each password offered.
#[derive(Debug)]
struct Accepting {
    password: Option<String>,
    counts: Arc<FtpCounts>,
}

impl std::fmt::Debug for FtpCounts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FtpCounts").finish_non_exhaustive()
    }
}

#[async_trait]
impl Authenticator for Accepting {
    async fn authenticate(&self, username: &str, creds: &Credentials) -> Result<Principal, AuthenticationError> {
        let offered = creds.password.clone().unwrap_or_default();
        let accepted = matches!(username, "anonymous" | "ftp")
            || (username.starts_with(USER) && self.password.as_ref().is_none_or(|password| *password == offered));

        self.counts.passwords.lock().expect("passwords").push(offered);

        if accepted {
            Ok(Principal {
                username: username.to_owned(),
            })
        } else {
            Err(AuthenticationError::BadPassword)
        }
    }

    fn name(&self) -> &str {
        "test"
    }
}

/// How the server is made, kept for each control connection.
#[derive(Clone)]
struct Build {
    root: PathBuf,
    tls: Tls,
    certs: Option<(PathBuf, PathBuf)>,
    passive: std::ops::RangeInclusive<u16>,
    authenticator: Arc<Accepting>,
    chmod: bool,
}

impl Build {
    fn server(&self) -> libunftp::Server<Filesystem, DefaultUser> {
        let root = self.root.clone();
        let mut builder = ServerBuilder::with_authenticator(
            Box::new(move || Filesystem::new(root.clone()).expect("the served folder")),
            Arc::clone(&self.authenticator) as Arc<dyn Authenticator + Send + Sync>,
        )
        .greeting("Pairpane test server")
        .passive_ports(self.passive.clone());

        if let (Some((cert, key)), true) = (&self.certs, self.tls != Tls::Off) {
            builder = builder.ftps(cert, key);

            if self.tls == Tls::Required {
                builder = builder.ftps_required(FtpsRequired::All, FtpsRequired::All);
            }
        }

        if self.chmod {
            builder = builder.site_command("CHMOD", chmod::Chmod::new(self.root.clone()));
        }

        builder.build().expect("an FTP server")
    }
}

/// A running FTP server. Dropping it stops it.
///
/// It listens on a socket this struct holds, and gives each control connection to `libunftp` itself (so there is no
/// moment, as with a port that is picked and released, when another program can take the port). The data connections
/// are passive only, on a block of 1000 ports that is picked at random for each server, so that servers that run side
/// by side rarely meet (when they do, `libunftp` tries another port).
pub struct FtpTestServer {
    addr: SocketAddr,
    root: TempDir,
    /// Holds the certificate files the server reads for each control connection.
    _tls_dir: TempDir,
    certs: Certs,
    counts: Arc<FtpCounts>,
    runtime: Option<Runtime>,
}

impl FtpTestServer {
    pub fn start(settings: FtpSettings) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("a runtime");
        let root = tempfile::tempdir().expect("temp dir");
        let tls_dir = tempfile::tempdir().expect("temp dir");
        let certs = Certs::make(settings.cert);
        let cert_path = tls_dir.path().join("server.pem");
        let key_path = tls_dir.path().join("server.key");

        std::fs::write(&cert_path, &certs.cert_pem).expect("certificate written");
        std::fs::write(&key_path, &certs.key_pem).expect("key written");

        let counts = Arc::new(FtpCounts::default());
        let build = Build {
            root: root.path().to_owned(),
            tls: settings.tls,
            certs: Some((cert_path, key_path)),
            passive: passive_block(),
            authenticator: Arc::new(Accepting {
                password: settings.password,
                counts: Arc::clone(&counts),
            }),
            chmod: settings.chmod,
        };
        let listener = std::net::TcpListener::bind((HOST, 0)).expect("a port");
        let addr = listener.local_addr().expect("an address");

        listener.set_nonblocking(true).expect("non-blocking");

        // Built once here to fail in the test that asked for it, not in a task nobody looks at.
        drop(build.server());

        let accepted = Arc::clone(&counts);

        runtime.spawn(async move {
            let listener = TcpListener::from_std(listener).expect("a listener");

            while let Ok((stream, _)) = listener.accept().await {
                accepted.connections.fetch_add(1, Ordering::Relaxed);

                let server = build.server();

                tokio::spawn(async move {
                    let _ = server.service(stream).await;
                });
            }
        });

        Self {
            addr,
            root,
            _tls_dir: tls_dir,
            certs,
            counts,
            runtime: Some(runtime),
        }
    }

    /// The control port.
    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    /// The address to connect to.
    pub fn host(&self) -> &'static str {
        HOST
    }

    /// The folder it serves as `/`; a test fills it.
    pub fn root(&self) -> &Path {
        self.root.path()
    }

    /// Makes `name` (below `/`) with `content`, and the folders above it.
    pub fn put(&self, name: &str, content: &[u8]) {
        super::put_file(self.root.path(), name, content);
    }

    /// The authority's certificate (DER): a client's test trust root. The server's certificate is from it unless the kind
    /// is `SelfSigned`.
    pub fn ca_der(&self) -> Vec<u8> {
        self.certs.ca_der.clone()
    }

    /// The server's own certificate (DER), which a pin is made of.
    pub fn cert_der(&self) -> Vec<u8> {
        self.certs.cert_der.clone()
    }

    /// The counts of what the server saw.
    pub fn counts(&self) -> &Arc<FtpCounts> {
        &self.counts
    }

    /// How many passwords the server was offered (right or wrong).
    pub fn password_attempts(&self) -> usize {
        self.counts.passwords.lock().expect("passwords").len()
    }

    /// The passwords offered so far, in order.
    pub fn passwords(&self) -> Vec<String> {
        self.counts.passwords.lock().expect("passwords").clone()
    }

    /// Control connections accepted so far.
    pub fn connections(&self) -> usize {
        self.counts.connections.load(Ordering::Relaxed)
    }

    /// A proxy in front of the control port, for a test that needs to lose the connection (see [`FtpProxy`]).
    pub fn proxy(&self) -> FtpProxy {
        FtpProxy::start(self.port())
    }
}

impl Drop for FtpTestServer {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

/// A block of 1000 ports at a random place in 20000..=59999.
fn passive_block() -> std::ops::RangeInclusive<u16> {
    let mut bytes = [0u8; 2];

    getrandom::fill(&mut bytes).expect("random bytes");

    let start = 20_000 + (u16::from_ne_bytes(bytes) % 39) * 1000;

    start..=start + 999
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpStream;

    use super::probe::{connect, wait_until_stopped};
    use super::*;

    /// The reply lines (up to and with the last) to `command`, or to nothing for the greeting.
    fn talk(stream: &mut BufReader<TcpStream>, command: Option<&str>) -> Vec<String> {
        if let Some(command) = command {
            stream
                .get_mut()
                .write_all(format!("{command}\r\n").as_bytes())
                .expect("sent");
        }

        let mut lines = Vec::new();

        loop {
            let mut line = String::new();

            assert_ne!(
                stream.read_line(&mut line).expect("a reply"),
                0,
                "the server hung up: {lines:?}"
            );

            let last = line.len() >= 4 && line.as_bytes()[3] == b' ';

            lines.push(line.trim_end().to_owned());

            if last {
                return lines;
            }
        }
    }

    #[test]
    fn plain_server_greets_and_signs_in() {
        let server = FtpTestServer::start(FtpSettings {
            tls: Tls::Off,
            ..FtpSettings::default()
        });
        let mut control = connect(server.port());

        assert!(talk(&mut control, None)[0].starts_with("220"));
        assert!(talk(&mut control, Some("USER me"))[0].starts_with("331"));
        assert!(talk(&mut control, Some("PASS wrong"))[0].starts_with("530"));
        assert!(talk(&mut control, Some("USER me"))[0].starts_with("331"));
        assert!(talk(&mut control, Some("PASS correct horse"))[0].starts_with("230"));
        assert_eq!(server.password_attempts(), 2);
        assert_eq!(server.passwords(), ["wrong", "correct horse"]);
        assert_eq!(server.connections(), 1);
    }

    #[test]
    fn put_files_are_served() {
        let server = FtpTestServer::start(FtpSettings {
            tls: Tls::Off,
            password: None,
            ..FtpSettings::default()
        });

        server.put("a/b.txt", b"hello");

        let mut control = connect(server.port());

        talk(&mut control, None);
        talk(&mut control, Some("USER anonymous"));
        assert!(talk(&mut control, Some("PASS x"))[0].starts_with("230"));
        assert!(talk(&mut control, Some("SIZE /a/b.txt"))[0].starts_with("213 5"));
    }

    #[test]
    fn serves_a_file_on_a_passive_data_connection() {
        let server = FtpTestServer::start(FtpSettings {
            tls: Tls::Off,
            ..FtpSettings::default()
        });

        server.put("docs/a b.txt", b"hello");

        let mut control = connect(server.port());

        talk(&mut control, None);
        talk(&mut control, Some("USER me"));
        talk(&mut control, Some("PASS correct horse"));

        let reply = talk(&mut control, Some("EPSV"));
        let port: u16 = reply[0]
            .split("|||")
            .nth(1)
            .and_then(|rest| rest.split('|').next())
            .and_then(|port| port.parse().ok())
            .expect("a port");
        let mut data = TcpStream::connect((HOST, port)).expect("data connection");

        assert!(talk(&mut control, Some("RETR /docs/a b.txt"))[0].starts_with("150"));

        let mut bytes = Vec::new();

        std::io::Read::read_to_end(&mut data, &mut bytes).expect("the file");

        assert_eq!(bytes, b"hello");
        assert!(talk(&mut control, None)[0].starts_with("226"));
    }

    #[test]
    fn tls_is_offered_or_refused() {
        for (tls, answer) in [(Tls::Off, "5"), (Tls::Offered, "234"), (Tls::Required, "234")] {
            let server = FtpTestServer::start(FtpSettings {
                tls,
                ..FtpSettings::default()
            });
            let mut control = connect(server.port());

            talk(&mut control, None);

            let reply = talk(&mut control, Some("AUTH TLS"));

            assert!(reply[0].starts_with(answer), "{tls:?}: {reply:?}");
        }
    }

    #[test]
    fn required_tls_refuses_a_plain_sign_in() {
        let server = FtpTestServer::start(FtpSettings {
            tls: Tls::Required,
            ..FtpSettings::default()
        });
        let mut control = connect(server.port());

        talk(&mut control, None);

        let reply = talk(&mut control, Some("USER me"));

        assert!(reply[0].starts_with('5'), "{reply:?}");
        assert_eq!(server.password_attempts(), 0);
    }

    #[test]
    fn stops_when_dropped() {
        let server = FtpTestServer::start(FtpSettings::default());
        let port = server.port();
        let mut control = connect(port);

        talk(&mut control, None);
        drop(server);

        wait_until_stopped(port);
    }
}
