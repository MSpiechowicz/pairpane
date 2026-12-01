//! A pin: how it is written and read, and how a refusal of a certificate gives it to the app.

use std::io;

use pretty_assertions::assert_eq;

use crate::pin::CertificateRefusal;
use crate::{CertPin, CertProblem, refused_certificate};

/// The SHA-256 of the three bytes `abc`.
const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

#[test]
fn a_pin_is_the_sha256_of_the_der() {
    assert_eq!(CertPin::of_der(b"abc").to_hex(), ABC);
    assert_ne!(CertPin::of_der(b"abc"), CertPin::of_der(b"abd"));
    assert_eq!(CertPin::of_der(b"abc"), CertPin::of_der(b"abc"));
}

#[test]
fn a_pin_is_shown_as_uppercase_pairs_joined_by_colons() {
    let shown = CertPin::of_der(b"abc").fingerprint();

    assert_eq!(
        shown,
        "BA:78:16:BF:8F:01:CF:EA:41:41:40:DE:5D:AE:22:23:B0:03:61:A3:96:17:7A:9C:B4:10:FF:61:F2:00:15:AD"
    );
    assert_eq!(shown.len(), 32 * 3 - 1);
}

#[test]
fn only_64_lowercase_hexadecimal_digits_are_a_pin() {
    let pin = CertPin::parse(ABC).expect("a pin");

    assert_eq!(pin, CertPin::of_der(b"abc"));
    assert_eq!(pin.to_hex(), ABC);

    for bad in [
        "",
        &ABC[..63],
        &format!("{ABC}0"),
        &ABC.to_uppercase(),
        &format!("g{}", &ABC[1..]),
        &format!(" {}", &ABC[1..]),
        &format!("{ABC}\n")[1..],
        &CertPin::of_der(b"abc").fingerprint(),
        "\u{e9}a7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015a",
    ] {
        assert!(CertPin::parse(bad).is_none(), "{bad:?}");
    }
}

#[test]
fn a_pin_does_not_show_in_a_debug_text() {
    let pin = CertPin::of_der(b"abc");

    assert!(!format!("{pin:?}").contains("ba78"));
    assert!(!format!("{pin:?}").to_lowercase().contains("ba:78"));
}

#[test]
fn a_refusal_with_a_pin_gives_its_reason_and_pin_and_says_its_fixed_text() {
    let pin = CertPin::of_der(b"abc");

    for (problem, text) in [
        (
            CertProblem::NotTrusted,
            "the server's certificate is not trusted by this computer",
        ),
        (CertProblem::WrongName, "the server's certificate is for another name"),
        (
            CertProblem::Expired,
            "the server's certificate has expired or is not valid yet",
        ),
    ] {
        let error = io::Error::new(
            io::ErrorKind::PermissionDenied,
            CertificateRefusal {
                text,
                problem,
                pin: pin.clone(),
            },
        );

        assert_eq!(error.to_string(), text);
        assert_eq!(refused_certificate(&error), Some((problem, pin.clone())));
    }
}

#[test]
fn another_error_is_not_a_certificate_that_may_be_trusted() {
    for error in [
        io::Error::from(io::ErrorKind::PermissionDenied),
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the server's certificate is for another name",
        ),
        io::Error::other("the secure connection could not be set up"),
    ] {
        assert_eq!(refused_certificate(&error), None);
    }
}
