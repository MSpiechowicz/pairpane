//! The FTPS server's certificates, as a client's TLS check sees them: each [`CertKind`] is accepted or refused for the
//! reason it is meant for, with the test authority as the only trust root.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::Duration;

use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, ClientConnection, RootCertStore};

use super::{CertKind, FtpSettings, FtpTestServer, HOST, Tls};

/// Whether `AUTH TLS` and a handshake for `name` succeed, or the error text.
fn handshake(kind: CertKind, name: &'static str) -> Result<(), String> {
    let server = FtpTestServer::start(FtpSettings {
        tls: Tls::Required,
        cert: kind,
        ..FtpSettings::default()
    });
    let mut roots = RootCertStore::empty();

    roots.add(CertificateDer::from(server.ca_der())).expect("a root");

    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    let tcp = TcpStream::connect((HOST, server.port())).expect("connected");

    tcp.set_read_timeout(Some(Duration::from_secs(10))).expect("timeout");

    let mut control = BufReader::new(tcp);
    let mut line = String::new();

    control.read_line(&mut line).expect("a greeting");
    control.get_mut().write_all(b"AUTH TLS\r\n").expect("sent");
    line.clear();
    control.read_line(&mut line).expect("a reply");

    assert!(line.starts_with("234"), "{line}");

    let mut tcp = control.into_inner();
    let mut connection =
        ClientConnection::new(Arc::new(config), ServerName::try_from(name).expect("a name")).expect("a connection");

    while connection.is_handshaking() {
        connection.complete_io(&mut tcp).map_err(|error| error.to_string())?;
    }

    Ok(())
}

#[test]
fn a_trusted_certificate_is_good_for_the_address_and_for_localhost() {
    handshake(CertKind::Trusted, "127.0.0.1").expect("the address");
    handshake(CertKind::Trusted, "localhost").expect("the name");
}

#[test]
fn the_bad_certificates_are_each_refused() {
    for (kind, name, reason) in [
        (CertKind::WrongName, "127.0.0.1", "not valid for name"),
        (CertKind::Expired, "127.0.0.1", "expired"),
        (CertKind::SelfSigned, "127.0.0.1", "UnknownIssuer"),
    ] {
        let error = handshake(kind, name).expect_err("refused");

        assert!(error.contains(reason), "{kind:?}: {error}");
    }
}
