//! What a refusal of the system's verifier comes to, for every cause that rustls 0.23.46 has (`CertificateError` is
//! `non_exhaustive`, so a cause added later cannot be made to fail the build: it is refused as [`Refused::Other`] until it is
//! listed in [`Refused::of`] and here).

#![allow(deprecated)]

use std::io;
use std::sync::Arc;

use rustls::pki_types::{ServerName, UnixTime};
use rustls::{CertificateError, Error as TlsError, ExtendedKeyPurpose, OtherError};

use super::Refused;

fn time() -> UnixTime {
    UnixTime::since_unix_epoch(Default::default())
}

/// Every cause of rustls 0.23.46 and what it comes to.
fn causes() -> Vec<(CertificateError, Refused)> {
    vec![
        (CertificateError::BadEncoding, Refused::NotTrusted),
        (CertificateError::Expired, Refused::Expired),
        (
            CertificateError::ExpiredContext {
                time: time(),
                not_after: time(),
            },
            Refused::Expired,
        ),
        (CertificateError::NotValidYet, Refused::Expired),
        (
            CertificateError::NotValidYetContext {
                time: time(),
                not_before: time(),
            },
            Refused::Expired,
        ),
        (CertificateError::Revoked, Refused::Revoked),
        (CertificateError::UnhandledCriticalExtension, Refused::NotTrusted),
        (CertificateError::UnknownIssuer, Refused::NotTrusted),
        (CertificateError::UnknownRevocationStatus, Refused::Other),
        (CertificateError::ExpiredRevocationList, Refused::Other),
        (
            CertificateError::ExpiredRevocationListContext {
                time: time(),
                next_update: time(),
            },
            Refused::Other,
        ),
        (CertificateError::BadSignature, Refused::NotTrusted),
        (CertificateError::UnsupportedSignatureAlgorithm, Refused::NotTrusted),
        (
            CertificateError::UnsupportedSignatureAlgorithmContext {
                signature_algorithm_id: Vec::new(),
                supported_algorithms: Vec::new(),
            },
            Refused::NotTrusted,
        ),
        (
            CertificateError::UnsupportedSignatureAlgorithmForPublicKeyContext {
                signature_algorithm_id: Vec::new(),
                public_key_algorithm_id: Vec::new(),
            },
            Refused::NotTrusted,
        ),
        (CertificateError::NotValidForName, Refused::WrongName),
        (
            CertificateError::NotValidForNameContext {
                expected: ServerName::try_from("files.example").expect("a name"),
                presented: Vec::new(),
            },
            Refused::WrongName,
        ),
        (CertificateError::InvalidPurpose, Refused::Other),
        (
            CertificateError::InvalidPurposeContext {
                required: ExtendedKeyPurpose::ServerAuth,
                presented: Vec::new(),
            },
            Refused::Other,
        ),
        (CertificateError::InvalidOcspResponse, Refused::Other),
        (CertificateError::ApplicationVerificationFailure, Refused::NotTrusted),
        // How macOS reports a self-signed certificate: it may be trusted by hand.
        (
            CertificateError::Other(OtherError(Arc::new(io::Error::other("a platform error")))),
            Refused::NotTrusted,
        ),
    ]
}

#[test]
fn every_cause_of_a_refused_certificate_comes_to_its_reason() {
    let causes = causes();

    // All of them: 22 in rustls 0.23.46, each listed once above.
    assert_eq!(causes.len(), 22);

    for (cause, expected) in causes {
        assert_eq!(
            Refused::of(&TlsError::InvalidCertificate(cause.clone())),
            expected,
            "{cause:?}"
        );
    }
}

#[test]
fn an_error_that_is_not_about_the_certificate_is_never_trusted_by_hand() {
    assert_eq!(Refused::of(&TlsError::General("x".to_owned())), Refused::Other);
}
