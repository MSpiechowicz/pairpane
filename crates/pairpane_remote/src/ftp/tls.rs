//! The TLS of FTPS: who is trusted, why a certificate was refused, and the sessions the data connections resume.
//!
//! The certificate of the server is judged by the platform's own verifier (the system's certificate store, as for the other
//! connections of the app), wrapped in a [`CheckedVerifier`] that records why it refused a certificate. The TLS library
//! reports a refusal as a text only (`FtpError::SecureError`) or as an `io::Error` of a read that was the handshake, so the
//! reason is kept in a [`Slot`] the connection can ask. A refused certificate is final: there is no fallback to plain FTP and
//! nothing is sent but the handshake.
//!
//! A saved connection may hold a pin ([`CertPin`]): the certificate the user chose to trust although the system does not.
//! The system's verifier still judges first, and a certificate it accepts needs no pin (the pin adds trust and does not
//! restrict: a certificate the system trusts passes whatever the pin is). One it refuses is accepted when its SHA-256 is
//! the pin, but only for a problem that the user may trust by hand, which is as the platform's verifier reports it: never a
//! revoked one, nor one whose check could not be made (the revocation status is unknown or out of date, the status given
//! with it is not valid, the certificate is not for this use), nor an error that is not about the certificate. On some
//! platforms a wrong certificate use or an unknown revocation status is reported as not trusted, and can then be trusted
//! by hand; `Other` (how macOS reports a self-signed certificate) is not refused. A malformed certificate (a bad encoding
//! or signature, an unsupported algorithm) is trustable by hand in the same way: the user's decision is about exactly that
//! certificate (its pin) and the server must prove it holds its key. The name, the dates and the chain are not looked at
//! then (that is what the pin is for), but the signature of the handshake is checked against the certificate's key, as for
//! any other. A certificate that is not the pinned one is refused as changed. Without a pin, the refusal carries the
//! certificate's pin, so that the app may ask the user about it.
//!
//! One [`Tls`] belongs to a site. Its connections share a session store: a server that requires the data connection to
//! resume the session of the control connection (vsftpd's `require_ssl_reuse`) finds it there. A site that is open under a
//! certificate trusted by hand is held by its pin (`Tls::pin`): while it is open, another connect to the same server
//! without that pin, or with another, is refused until it is disconnected.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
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
use crate::pin::{CertPin, CertProblem, CertificateRefusal};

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
    /// A certificate that is not the one trusted for the connection (its pin).
    Changed,
    /// The check itself failed, or could not be made.
    Other,
}

impl Refused {
    // The deprecated cause is still one that a verifier may report.
    #[allow(deprecated)]
    pub(super) fn of(error: &TlsError) -> Self {
        match error {
            TlsError::InvalidCertificate(cause) => match cause {
                CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. } => Self::WrongName,
                CertificateError::Expired
                | CertificateError::ExpiredContext { .. }
                | CertificateError::NotValidYet
                | CertificateError::NotValidYetContext { .. } => Self::Expired,
                CertificateError::Revoked => Self::Revoked,
                // The check could not be made (the revocation status is unknown or out of date, the certificate is not for
                // this use, the status given with it is not valid): nothing the user may trust by hand.
                CertificateError::UnknownRevocationStatus
                | CertificateError::ExpiredRevocationList
                | CertificateError::ExpiredRevocationListContext { .. }
                | CertificateError::InvalidOcspResponse
                | CertificateError::InvalidPurpose
                | CertificateError::InvalidPurposeContext { .. } => Self::Other,
                // Every other: as the platform's verifier reports it (a malformed certificate or a signature that does not
                // fit, `Other` that macOS reports a self-signed certificate with). A cause that rustls adds later is not
                // trusted by hand until it is listed here.
                CertificateError::UnknownIssuer
                | CertificateError::BadEncoding
                | CertificateError::BadSignature
                | CertificateError::UnhandledCriticalExtension
                | CertificateError::UnsupportedSignatureAlgorithm
                | CertificateError::UnsupportedSignatureAlgorithmContext { .. }
                | CertificateError::UnsupportedSignatureAlgorithmForPublicKeyContext { .. }
                | CertificateError::ApplicationVerificationFailure
                | CertificateError::Other(_) => Self::NotTrusted,
                _ => Self::Other,
            },
            _ => Self::Other,
        }
    }

    /// Why the user may be asked to trust the certificate: only for a refusal of a certificate that is not trusted, not for
    /// one that was revoked, is not the pinned one, or whose check failed.
    fn problem(self) -> Option<CertProblem> {
        match self {
            Self::NotTrusted => Some(CertProblem::NotTrusted),
            Self::WrongName => Some(CertProblem::WrongName),
            Self::Expired => Some(CertProblem::Expired),
            Self::Revoked | Self::Changed | Self::Other => None,
        }
    }

    fn text(self) -> &'static str {
        match self {
            Self::NotTrusted => "the server's certificate is not trusted by this computer",
            Self::WrongName => "the server's certificate is for another name",
            Self::Expired => "the server's certificate has expired or is not valid yet",
            Self::Revoked => "the server's certificate has been revoked",
            Self::Changed => {
                "the server's certificate is not the one trusted for this connection; the connection was refused"
            }
            Self::Other => "the secure connection could not be set up",
        }
    }

    /// The error of a certificate that was refused, without the pin of the certificate: `PermissionDenied`, as for a host
    /// key that is not trusted.
    pub(super) fn plain(self) -> io::Error {
        match self {
            Self::Other => secure(),
            _ => fail(io::ErrorKind::PermissionDenied, self.text()),
        }
    }

    /// [`Refused::plain`], and for a certificate that the user may trust, the reason and the `pin` of the certificate (see
    /// [`refused_certificate`](crate::refused_certificate)).
    fn error(self, pin: &CertPin) -> io::Error {
        match self.problem() {
            Some(problem) => io::Error::new(
                io::ErrorKind::PermissionDenied,
                CertificateRefusal {
                    text: self.text(),
                    problem,
                    pin: pin.clone(),
                },
            ),
            None => self.plain(),
        }
    }
}

/// Where a connection's verifier writes why it refused a certificate, and the pin of that certificate.
#[derive(Debug, Clone, Default)]
pub(super) struct Slot(Arc<Mutex<Option<(Refused, CertPin)>>>);

impl Slot {
    /// Records why the certificate with this `pin` was refused.
    pub(super) fn set(&self, reason: Refused, pin: CertPin) {
        *self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some((reason, pin));
    }

    /// Why the certificate was refused, if it was.
    pub(super) fn refusal(&self) -> Option<Refused> {
        self.seen().map(|(reason, _)| reason)
    }

    fn seen(&self) -> Option<(Refused, CertPin)> {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone()
    }

    /// What `error` of the connection says: the refusal of the certificate when there was one (a handshake that failed
    /// shows as the failure of the read that needed it), else what the error is (see [`from_ftp`]).
    pub(super) fn explain(&self, error: &FtpError, looks: bool) -> io::Error {
        self.seen()
            .map_or_else(|| from_ftp(error, looks), |(reason, pin)| reason.error(&pin))
    }

    /// `error` of a read or write of a data connection, or the refusal of the certificate.
    pub(super) fn refine(&self, error: io::Error) -> io::Error {
        self.seen().map_or(error, |(reason, pin)| reason.error(&pin))
    }
}

/// The platform's verifier, which says why it refuses a certificate to a [`Slot`] as well as to the TLS library, and which
/// accepts the one certificate that the user pinned.
#[derive(Debug)]
struct CheckedVerifier {
    inner: Arc<dyn ServerCertVerifier>,
    slot: Slot,
    pin: Option<CertPin>,
    /// Set when a certificate was accepted by the pin only: the system did not trust it.
    relied: Arc<AtomicBool>,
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
        let error = match self
            .inner
            .verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)
        {
            Ok(verified) => return Ok(verified),
            Err(error) => error,
        };
        let reason = Refused::of(&error);
        let seen = CertPin::of_der(end_entity);

        // Only a certificate that the user may trust by hand is accepted for its pin: not a revoked one, and not one whose
        // check failed or could not be made (a malformed one is, see the module docs).
        if reason.problem().is_none() {
            self.slot.set(reason, seen);

            return Err(error);
        }

        match &self.pin {
            Some(pin) if *pin == seen => {
                self.relied.store(true, Ordering::Release);

                Ok(ServerCertVerified::assertion())
            }
            Some(_) => {
                self.slot.set(Refused::Changed, seen);

                Err(TlsError::InvalidCertificate(
                    CertificateError::ApplicationVerificationFailure,
                ))
            }
            None => {
                self.slot.set(reason, seen);

                Err(error)
            }
        }
    }

    // The handshake signatures are the inner verifier's, for a pinned certificate too: they only check the signature against
    // the key of the certificate (in `rustls-platform-verifier` 0.7.1 on every platform), whatever the chain did.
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
    /// The certificate the user trusts for the site although the system does not.
    pin: Option<CertPin>,
    relied: Arc<AtomicBool>,
}

impl Tls {
    /// The settings for a site: TLS 1.2 and 1.3 on the `ring` provider, no client certificate, the certificate `pin` trusted
    /// when the system does not. An error when there is no certificate store to judge by.
    pub(super) fn new(hooks: &Hooks, pin: Option<CertPin>) -> io::Result<Self> {
        let provider = Arc::new(ring::default_provider());
        let verifier = hooks.verifier(&provider).map_err(|_| secure())?;

        Ok(Self {
            provider,
            verifier,
            sessions: Arc::new(ClientSessionMemoryCache::new(SESSIONS)),
            pin,
            relied: Arc::new(AtomicBool::new(false)),
        })
    }

    /// The pin the site holds its certificate by: the one given, once a certificate was accepted by it alone. `None` for a
    /// site whose certificate the system trusts, whatever pin it was connected with.
    pub(super) fn pin(&self) -> Option<CertPin> {
        self.pin.clone().filter(|_| self.relied.load(Ordering::Acquire))
    }

    /// The connector for one connection (and the data connections it opens), and the slot its refusal of a certificate is
    /// written to.
    pub(super) fn connector(&self) -> io::Result<(RustlsConnector, Slot)> {
        let slot = Slot::default();
        let verifier = CheckedVerifier {
            inner: Arc::clone(&self.verifier),
            slot: slot.clone(),
            pin: self.pin.clone(),
            relied: Arc::clone(&self.relied),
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

#[cfg(test)]
mod refused_tests;

#[cfg(test)]
mod tests {
    use super::*;

    /// A verifier that judges every certificate the same way.
    #[derive(Debug)]
    struct Fixed(Result<(), TlsError>);

    impl ServerCertVerifier for Fixed {
        fn verify_server_cert(
            &self,
            _: &CertificateDer<'_>,
            _: &[CertificateDer<'_>],
            _: &ServerName<'_>,
            _: &[u8],
            _: UnixTime,
        ) -> Result<ServerCertVerified, TlsError> {
            match &self.0 {
                Ok(()) => Ok(ServerCertVerified::assertion()),
                Err(error) => Err(error.clone()),
            }
        }

        fn verify_tls12_signature(
            &self,
            _: &[u8],
            _: &CertificateDer<'_>,
            _: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, TlsError> {
            Ok(HandshakeSignatureValid::assertion())
        }

        fn verify_tls13_signature(
            &self,
            _: &[u8],
            _: &CertificateDer<'_>,
            _: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, TlsError> {
            Ok(HandshakeSignatureValid::assertion())
        }

        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
            Vec::new()
        }
    }

    const DER: &[u8] = b"a certificate";

    /// What a verifier that the system judges `judged` and that holds `pin` says of the certificate `DER`, with the slot it
    /// wrote to and whether the pin was what accepted it.
    fn verdict(judged: Result<(), CertificateError>, pin: Option<&[u8]>) -> (bool, Option<Refused>, bool) {
        failure(judged.map_err(TlsError::InvalidCertificate), pin)
    }

    /// [`verdict`] for any error of the system's verifier.
    fn failure(judged: Result<(), TlsError>, pin: Option<&[u8]>) -> (bool, Option<Refused>, bool) {
        let slot = Slot::default();
        let relied = Arc::new(AtomicBool::new(false));
        let verifier = CheckedVerifier {
            inner: Arc::new(Fixed(judged)),
            slot: slot.clone(),
            pin: pin.map(CertPin::of_der),
            relied: Arc::clone(&relied),
        };
        let name = ServerName::try_from("files.example").expect("a name");
        let accepted = verifier
            .verify_server_cert(
                &CertificateDer::from(DER),
                &[],
                &name,
                &[],
                UnixTime::since_unix_epoch(Default::default()),
            )
            .is_ok();

        (accepted, slot.refusal(), relied.load(Ordering::Acquire))
    }

    #[test]
    fn a_certificate_the_system_trusts_is_accepted_and_the_pin_is_not_what_accepted_it() {
        assert_eq!(verdict(Ok(()), None), (true, None, false));
        assert_eq!(verdict(Ok(()), Some(b"another")), (true, None, false));
        assert_eq!(verdict(Ok(()), Some(DER)), (true, None, false));
    }

    #[test]
    fn a_certificate_the_system_does_not_trust_is_accepted_for_its_pin_and_for_nothing_else() {
        for cause in [
            CertificateError::UnknownIssuer,
            CertificateError::NotValidForName,
            CertificateError::Expired,
            CertificateError::NotValidYet,
            CertificateError::BadSignature,
        ] {
            assert_eq!(verdict(Err(cause.clone()), Some(DER)), (true, None, true), "{cause:?}");
            assert_eq!(
                verdict(Err(cause.clone()), Some(b"another")),
                (false, Some(Refused::Changed), false),
                "{cause:?}"
            );
        }

        assert_eq!(
            verdict(Err(CertificateError::UnknownIssuer), None),
            (false, Some(Refused::NotTrusted), false)
        );
        assert_eq!(
            verdict(Err(CertificateError::NotValidForName), None),
            (false, Some(Refused::WrongName), false)
        );
    }

    #[test]
    fn a_revoked_certificate_is_refused_whatever_the_pin_says() {
        assert_eq!(
            verdict(Err(CertificateError::Revoked), Some(DER)),
            (false, Some(Refused::Revoked), false)
        );
        assert_eq!(
            verdict(Err(CertificateError::Revoked), None),
            (false, Some(Refused::Revoked), false)
        );
    }

    #[test]
    fn a_certificate_whose_check_failed_or_could_not_be_made_is_refused_whatever_the_pin_says() {
        let cases = [
            TlsError::InvalidCertificate(CertificateError::UnknownRevocationStatus),
            TlsError::InvalidCertificate(CertificateError::ExpiredRevocationList),
            TlsError::InvalidCertificate(CertificateError::InvalidPurpose),
            TlsError::General("the check failed".to_owned()),
        ];

        for error in cases {
            assert_eq!(
                failure(Err(error.clone()), Some(DER)),
                (false, Some(Refused::Other), false),
                "{error:?}"
            );
            assert_eq!(
                failure(Err(error.clone()), None),
                (false, Some(Refused::Other), false),
                "{error:?}"
            );
        }
    }

    #[test]
    fn a_site_is_held_by_its_pin_only_when_the_pin_was_what_accepted_the_certificate() {
        let hooks = Hooks::new();
        let pin = CertPin::of_der(DER);
        let tls = Tls::new(&hooks, Some(pin.clone())).expect("settings");

        assert_eq!(tls.pin(), None, "nothing was accepted yet");

        tls.relied.store(true, Ordering::Release);

        assert_eq!(tls.pin(), Some(pin));
        assert_eq!(Tls::new(&hooks, None).expect("settings").pin(), None);
    }
}
