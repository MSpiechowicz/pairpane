//! The TLS of FTPS: who is trusted, why a certificate was refused, and the sessions the data connections resume.
//!
//! The certificate of the server is judged by the platform's own verifier (the system's certificate store, as for the other
//! connections of the app), wrapped in a [`CheckedVerifier`] that records why it refused a certificate. The TLS library
//! reports a refusal as a text only (`FtpError::SecureError`) or as an `io::Error` of a read that was the handshake, so the
//! reason is kept in a [`Slot`] the connection can ask. A refused certificate is final: there is no fallback to plain FTP and
//! nothing is sent but the handshake.
//!
//! One [`Tls`] belongs to a site. Its connections share a session store: a server that requires the data connection to
//! resume the session of the control connection (vsftpd's `require_ssl_reuse`) finds it there.

use std::io;
use std::sync::{Arc, Mutex};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::{ClientSessionMemoryCache, Resumption};
use rustls::crypto::{CryptoProvider, ring};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{CertificateError, ClientConfig, DigitallySignedStruct, Error as TlsError, SignatureScheme};
use suppaftp::RustlsConnector;
use suppaftp::types::FtpError;

use super::error::{from_ftp, secure};
use super::hooks::Hooks;
use crate::error::fail;

/// The servers whose sessions are remembered: one, the site's.
const SESSIONS: usize = 8;

/// Why a certificate was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Refused {
    /// Not issued by anyone the system trusts, or not valid in another way.
    NotTrusted,
    /// Valid, but for another name than the one connected to.
    WrongName,
    Expired,
    Revoked,
    /// The check itself failed.
    Other,
}

impl Refused {
    pub(super) fn of(error: &TlsError) -> Self {
        match error {
            TlsError::InvalidCertificate(cause) => match cause {
                CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. } => Self::WrongName,
                CertificateError::Expired
                | CertificateError::ExpiredContext { .. }
                | CertificateError::NotValidYet
                | CertificateError::NotValidYetContext { .. } => Self::Expired,
                CertificateError::Revoked => Self::Revoked,
                _ => Self::NotTrusted,
            },
            _ => Self::Other,
        }
    }

    /// The error of a certificate that was refused: `PermissionDenied`, as for a host key that is not trusted.
    pub(super) fn error(self) -> io::Error {
        let message = match self {
            Self::NotTrusted => "the server's certificate is not trusted by this computer",
            Self::WrongName => "the server's certificate is for another name",
            Self::Expired => "the server's certificate has expired or is not valid yet",
            Self::Revoked => "the server's certificate has been revoked",
            Self::Other => return secure(),
        };

        fail(io::ErrorKind::PermissionDenied, message)
    }
}

/// Where a connection's verifier writes why it refused a certificate.
#[derive(Debug, Clone, Default)]
pub(super) struct Slot(Arc<Mutex<Option<Refused>>>);

impl Slot {
    /// Records why a certificate was refused.
    pub(super) fn set(&self, reason: Refused) {
        *self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(reason);
    }

    /// Why the certificate was refused, if it was.
    pub(super) fn refusal(&self) -> Option<Refused> {
        *self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// What `error` of the connection says: the refusal of the certificate when there was one (a handshake that failed
    /// shows as the failure of the read that needed it), else what the error is (see [`from_ftp`]).
    pub(super) fn explain(&self, error: &FtpError, looks: bool) -> io::Error {
        self.refusal().map_or_else(|| from_ftp(error, looks), Refused::error)
    }

    /// `error` of a read or write of a data connection, or the refusal of the certificate.
    pub(super) fn refine(&self, error: io::Error) -> io::Error {
        self.refusal().map_or(error, Refused::error)
    }
}

/// The platform's verifier, which says why it refuses a certificate to a [`Slot`] as well as to the TLS library.
#[derive(Debug)]
struct CheckedVerifier {
    inner: Arc<dyn ServerCertVerifier>,
    slot: Slot,
}

impl ServerCertVerifier for CheckedVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        self.inner
            .verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)
            .inspect_err(|error| self.slot.set(Refused::of(error)))
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        self.inner.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        self.inner.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}

/// The TLS settings of a site.
#[derive(Clone)]
pub(super) struct Tls {
    provider: Arc<CryptoProvider>,
    verifier: Arc<dyn ServerCertVerifier>,
    sessions: Arc<ClientSessionMemoryCache>,
}

impl Tls {
    /// The settings for a site: TLS 1.2 and 1.3 on the `ring` provider, no client certificate. An error when there is no
    /// certificate store to judge by.
    pub(super) fn new(hooks: &Hooks) -> io::Result<Self> {
        let provider = Arc::new(ring::default_provider());
        let verifier = hooks.verifier(&provider).map_err(|_| secure())?;

        Ok(Self {
            provider,
            verifier,
            sessions: Arc::new(ClientSessionMemoryCache::new(SESSIONS)),
        })
    }

    /// The connector for one connection (and the data connections it opens), and the slot its refusal of a certificate is
    /// written to.
    pub(super) fn connector(&self) -> io::Result<(RustlsConnector, Slot)> {
        let slot = Slot::default();
        let verifier = CheckedVerifier {
            inner: Arc::clone(&self.verifier),
            slot: slot.clone(),
        };
        let mut config = ClientConfig::builder_with_provider(Arc::clone(&self.provider))
            .with_safe_default_protocol_versions()
            .map_err(|_| secure())?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(verifier))
            .with_no_client_auth();

        config.resumption = Resumption::store(Arc::clone(&self.sessions) as _);

        Ok((RustlsConnector::from(Arc::new(config)), slot))
    }
}
