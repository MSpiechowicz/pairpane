//! The certificates of the FTPS test server: a test authority (CA) and a certificate for `127.0.0.1` and `localhost`,
//! good or bad in the ways the tests need. Nothing here is a real key; every server makes its own.

use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair, KeyUsagePurpose,
    date_time_ymd,
};

/// What is wrong with the server's certificate, if anything.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CertKind {
    /// Good: for `127.0.0.1` and `localhost`, signed by the test authority ([`Certs::ca_der`]), in its dates.
    Trusted,
    /// Signed by the test authority and in its dates, but for another name (`other.example`).
    WrongName,
    /// For the right names and signed by the test authority, but its dates ended in 2021.
    Expired,
    /// For the right names and in its dates, but signed by itself: the test authority knows nothing of it.
    SelfSigned,
}

/// The made certificates: what the server serves and what a client trusts.
pub struct Certs {
    /// The test authority's certificate (DER): a client's test trust root. The same whatever the [`CertKind`]: for
    /// `SelfSigned` the server's certificate is not from it, so a client that trusts it still refuses that one.
    pub ca_der: Vec<u8>,
    /// The server's certificate (PEM).
    pub cert_pem: String,
    /// The server's certificate (DER), which a pin is made of.
    pub cert_der: Vec<u8>,
    /// The server's private key (PEM, PKCS#8).
    pub key_pem: String,
}

impl Certs {
    /// A new authority, and a certificate of the given kind.
    pub fn make(kind: CertKind) -> Self {
        let ca_key = KeyPair::generate().expect("a CA key");
        let mut ca_params = CertificateParams::new(Vec::<String>::new()).expect("CA parameters");

        ca_params
            .distinguished_name
            .push(DnType::CommonName, "Pairpane test authority");
        ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        ca_params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];

        let ca = ca_params.self_signed(&ca_key).expect("a CA certificate");
        let names = match kind {
            CertKind::WrongName => vec!["other.example".to_owned()],
            _ => vec!["127.0.0.1".to_owned(), "localhost".to_owned()],
        };
        let key = KeyPair::generate().expect("a server key");
        let mut params = CertificateParams::new(names).expect("server certificate parameters");

        params
            .distinguished_name
            .push(DnType::CommonName, "Pairpane test server");
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];

        if kind == CertKind::Expired {
            params.not_before = date_time_ymd(2020, 1, 1);
            params.not_after = date_time_ymd(2021, 1, 1);
        }

        let cert = if kind == CertKind::SelfSigned {
            params.self_signed(&key)
        } else {
            params.signed_by(&key, &Issuer::from_params(&ca_params, &ca_key))
        }
        .expect("a server certificate");

        Self {
            ca_der: ca.der().to_vec(),
            cert_pem: cert.pem(),
            cert_der: cert.der().to_vec(),
            key_pem: key.serialize_pem(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_is_made() {
        for kind in [
            CertKind::Trusted,
            CertKind::WrongName,
            CertKind::Expired,
            CertKind::SelfSigned,
        ] {
            let certs = Certs::make(kind);

            assert!(certs.cert_pem.contains("BEGIN CERTIFICATE"), "{kind:?}");
            assert!(certs.key_pem.contains("PRIVATE KEY"), "{kind:?}");
            assert!(!certs.ca_der.is_empty(), "{kind:?}");
            assert!(!certs.cert_der.is_empty(), "{kind:?}");
        }
    }
}
