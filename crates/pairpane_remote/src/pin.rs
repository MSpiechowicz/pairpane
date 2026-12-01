//! Trusting the certificate of one FTPS server for a saved connection: what the app shows the user to decide it
//! ([`UntrustedCertificate`]), the pin that is kept ([`CertPin`], the SHA-256 of the certificate) and how a refusal of a
//! certificate tells the app that it may be asked about ([`refused_certificate`]).
//!
//! A pin is the user's decision about one certificate, in the way a line of `known_hosts` is about one host key: the server
//! is trusted for that certificate although the system does not trust it. It adds trust and does not restrict: a
//! certificate the system trusts is accepted whatever the pin is. It is not a way round every check (see the `ftp`
//! module): a certificate the system reports as revoked is never trusted, and a different certificate that the system does
//! not trust either is refused.

use std::error::Error;
use std::fmt;
use std::io;

use sha2::{Digest, Sha256};

/// The bytes of a SHA-256 digest.
const DIGEST_BYTES: usize = 32;

/// The SHA-256 of the DER encoding of a server's certificate (the end entity, not the authority that issued it).
#[derive(Clone, PartialEq, Eq)]
pub struct CertPin([u8; DIGEST_BYTES]);

impl CertPin {
    /// The pin of the certificate `der`.
    pub fn of_der(der: &[u8]) -> Self {
        Self(Sha256::digest(der).into())
    }

    /// The pin written as [`CertPin::to_hex`] does it: exactly 64 lowercase hexadecimal digits, and nothing else is one.
    pub fn parse(hex: &str) -> Option<Self> {
        let bytes = hex.as_bytes();

        if bytes.len() != DIGEST_BYTES * 2 {
            return None;
        }

        let mut digest = [0; DIGEST_BYTES];

        for (byte, &[high, low]) in digest.iter_mut().zip(bytes.as_chunks::<2>().0) {
            *byte = (digit(high)? << 4) | digit(low)?;
        }

        Some(Self(digest))
    }

    /// 64 lowercase hexadecimal digits, as a saved connection keeps it.
    pub fn to_hex(&self) -> String {
        self.0.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    /// Uppercase hexadecimal pairs joined by colons, as the user is shown it.
    pub fn fingerprint(&self) -> String {
        self.0
            .iter()
            .map(|byte| format!("{byte:02X}"))
            .collect::<Vec<_>>()
            .join(":")
    }
}

/// The value of a lowercase hexadecimal digit.
fn digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

/// A pin is not secret, but it is shown only where the user decides about it: no `Debug` text holds it.
impl fmt::Debug for CertPin {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str("CertPin(..)")
    }
}

/// Why the system does not trust a certificate that the user may trust anyway. A revoked certificate is not among them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CertProblem {
    /// Not issued by anyone the system trusts (a self-signed one, or one of an authority it does not know).
    NotTrusted,
    /// Valid, but for another name than the one connected to.
    WrongName,
    /// Its dates do not include now: it has expired or is not valid yet.
    Expired,
}

/// A certificate of an FTPS server that the system does not trust, as the question to the user shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UntrustedCertificate {
    /// The host name or address the user connects to.
    pub host: String,
    pub port: u16,
    /// The name of the saved connection.
    pub name: String,
    pub problem: CertProblem,
    /// The SHA-256 of the certificate, as [`CertPin::fingerprint`] writes it.
    pub fingerprint: String,
    /// Whether the connection has a saved password: it worked before without a certificate trusted by hand, and the
    /// password is not sent when the user trusts this one.
    pub has_password: bool,
}

/// What a refusal of a certificate that may be trusted carries: its [`CertProblem`] and the pin of the certificate. Its text
/// is the fixed one of the refusal, as for any other.
#[derive(Debug)]
pub(crate) struct CertificateRefusal {
    pub(crate) text: &'static str,
    pub(crate) problem: CertProblem,
    pub(crate) pin: CertPin,
}

impl fmt::Display for CertificateRefusal {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(self.text)
    }
}

impl Error for CertificateRefusal {}

/// The reason and the pin of a certificate that `error` (of a connect to an FTPS server) refused, when the user may be
/// asked whether to trust it: `None` for any other error, and for a certificate that is never trusted (a revoked one, or one
/// that is not the pinned one).
pub fn refused_certificate(error: &io::Error) -> Option<(CertProblem, CertPin)> {
    let refusal = error.get_ref()?.downcast_ref::<CertificateRefusal>()?;

    Some((refusal.problem, refusal.pin.clone()))
}
