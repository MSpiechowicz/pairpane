use std::io;

use pretty_assertions::assert_eq;
use rustls::{CertificateError, Error as TlsError};
use suppaftp::types::{FtpError, Response};
use suppaftp::{ReplyTooLarge, Status};

use super::error::{code_of, from_ftp, from_io, from_reply, in_step};
use super::tls::{Refused, Slot};
use crate::{CertPin, CertProblem, refused_certificate};

/// What a server wrote that must never be shown or logged.
const SENTINEL: &str = "SECRET-FROM-THE-SERVER";

fn reply(code: u32) -> FtpError {
    FtpError::UnexpectedResponse(Response::new(
        Status::from(code),
        format!("{code} no way to /srv/{SENTINEL}\r\n").into_bytes(),
    ))
}

fn said(error: &FtpError, looks: bool) -> (io::ErrorKind, String) {
    let error = from_ftp(error, looks);

    (error.kind(), error.to_string())
}

#[test]
fn a_reply_says_what_its_code_says_and_never_what_the_server_wrote() {
    let cases = [
        (
            421,
            false,
            io::ErrorKind::ConnectionAborted,
            "the connection to the server was lost",
        ),
        (
            425,
            false,
            io::ErrorKind::Other,
            "the server could not open a data connection",
        ),
        (426, false, io::ErrorKind::Other, "the server ended the transfer"),
        (450, true, io::ErrorKind::NotFound, "no such file or folder"),
        (550, true, io::ErrorKind::NotFound, "no such file or folder"),
        (450, false, io::ErrorKind::Other, "the server refused it"),
        (550, false, io::ErrorKind::Other, "the server refused it"),
        (530, false, io::ErrorKind::PermissionDenied, "permission denied"),
        (
            500,
            false,
            io::ErrorKind::Unsupported,
            "the server does not support this",
        ),
        (
            502,
            false,
            io::ErrorKind::Unsupported,
            "the server does not support this",
        ),
        (
            504,
            true,
            io::ErrorKind::Unsupported,
            "the server does not support this",
        ),
        (
            553,
            false,
            io::ErrorKind::InvalidInput,
            "the server does not accept this name",
        ),
        (
            332,
            false,
            io::ErrorKind::Unsupported,
            "the server asks for an account, which is not supported",
        ),
        (451, false, io::ErrorKind::Other, "the server refused it"),
        (452, false, io::ErrorKind::StorageFull, "the server has no room for it"),
        (452, true, io::ErrorKind::StorageFull, "the server has no room for it"),
        (
            552,
            false,
            io::ErrorKind::StorageFull,
            "the server's storage limit is used up",
        ),
        (
            552,
            true,
            io::ErrorKind::StorageFull,
            "the server's storage limit is used up",
        ),
    ];

    for (code, looks, kind, text) in cases {
        let (got_kind, got_text) = said(&reply(code), looks);

        assert_eq!((got_kind, got_text.as_str()), (kind, text), "{code} {looks}");
        assert!(!got_text.contains(SENTINEL));
    }
}

#[test]
fn the_code_is_read_from_the_digits_the_reply_starts_with() {
    // The library has no status for 522 and 534.
    for code in [522, 534, 431] {
        let FtpError::UnexpectedResponse(response) = reply(code) else {
            unreachable!("a reply");
        };

        assert_eq!(code_of(&response), code);
    }

    let odd = Response::new(Status::NotAvailable, b"no digits here".to_vec());

    assert_eq!(code_of(&odd), 421);
}

#[test]
fn a_failure_of_the_connection_is_a_timeout_a_lost_connection_or_an_answer_that_is_too_long() {
    let connection = |kind| FtpError::ConnectionError(io::Error::new(kind, format!("{SENTINEL} 10.0.0.1:21")));

    for kind in [io::ErrorKind::TimedOut, io::ErrorKind::WouldBlock] {
        assert_eq!(
            said(&connection(kind), false),
            (io::ErrorKind::TimedOut, "the server did not answer in time".to_owned())
        );
    }

    for kind in [
        io::ErrorKind::ConnectionReset,
        io::ErrorKind::ConnectionAborted,
        io::ErrorKind::BrokenPipe,
        io::ErrorKind::UnexpectedEof,
        io::ErrorKind::Other,
    ] {
        assert_eq!(
            said(&connection(kind), false),
            (
                io::ErrorKind::ConnectionAborted,
                "the connection to the server was lost".to_owned()
            )
        );
    }

    let long = FtpError::ConnectionError(io::Error::new(io::ErrorKind::InvalidData, ReplyTooLarge));

    assert_eq!(
        said(&long, false),
        (io::ErrorKind::InvalidData, "the server's answer is too long".to_owned())
    );
}

#[test]
fn a_tls_failure_is_a_fixed_text_whatever_the_library_wrote() {
    let secure = (
        io::ErrorKind::Other,
        "the secure connection could not be set up".to_owned(),
    );

    assert_eq!(
        said(&FtpError::SecureError(format!("{SENTINEL} handshake")), false),
        secure
    );

    let tls = io::Error::new(io::ErrorKind::InvalidData, TlsError::General(SENTINEL.to_owned()));

    assert_eq!(from_io(&tls).to_string(), secure.1);
}

#[test]
fn other_failures_are_a_fixed_text() {
    assert_eq!(
        said(&FtpError::BadResponse, false),
        (
            io::ErrorKind::InvalidData,
            "the server sent something unexpected".to_owned()
        )
    );
    assert_eq!(
        said(&FtpError::DataConnectionAlreadyOpen, false),
        (io::ErrorKind::Other, "the connection is in use".to_owned())
    );
    assert_eq!(from_reply(999, true).to_string(), "the server refused it");
}

#[test]
fn only_an_answer_of_the_server_keeps_the_connection_in_step() {
    assert!(in_step(&reply(550)));
    assert!(in_step(&reply(530)));
    // The server is closing the connection.
    assert!(!in_step(&reply(421)));
    assert!(!in_step(&FtpError::BadResponse));
    assert!(!in_step(&FtpError::SecureError(String::new())));
    assert!(!in_step(&FtpError::ConnectionError(io::ErrorKind::TimedOut.into())));
}

#[test]
fn a_refused_certificate_is_told_apart_and_is_permission_denied() {
    let invalid = |cause| TlsError::InvalidCertificate(cause);
    let cases = [
        (
            invalid(CertificateError::UnknownIssuer),
            Refused::NotTrusted,
            "the server's certificate is not trusted by this computer",
        ),
        (
            invalid(CertificateError::BadSignature),
            Refused::NotTrusted,
            "the server's certificate is not trusted by this computer",
        ),
        (
            invalid(CertificateError::NotValidForName),
            Refused::WrongName,
            "the server's certificate is for another name",
        ),
        (
            invalid(CertificateError::Expired),
            Refused::Expired,
            "the server's certificate has expired or is not valid yet",
        ),
        (
            invalid(CertificateError::NotValidYet),
            Refused::Expired,
            "the server's certificate has expired or is not valid yet",
        ),
        (
            invalid(CertificateError::Revoked),
            Refused::Revoked,
            "the server's certificate has been revoked",
        ),
    ];

    for (cause, refused, text) in cases {
        assert_eq!(Refused::of(&cause), refused);

        let error = refused.plain();

        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(error.to_string(), text);
    }

    let other = Refused::of(&TlsError::General(SENTINEL.to_owned()));

    assert_eq!(other, Refused::Other);
    assert_eq!(other.plain().kind(), io::ErrorKind::Other);
    assert_eq!(other.plain().to_string(), "the secure connection could not be set up");
}

#[test]
fn a_refusal_that_was_recorded_takes_the_place_of_the_error_the_read_failed_with() {
    let slot = Slot::default();
    let handshake = FtpError::ConnectionError(io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid peer certificate".to_owned(),
    ));

    assert_eq!(slot.explain(&handshake, false).kind(), io::ErrorKind::ConnectionAborted);
    assert_eq!(
        slot.refine(io::ErrorKind::TimedOut.into()).kind(),
        io::ErrorKind::TimedOut
    );

    let pin = CertPin::of_der(b"a certificate");

    slot.set(Refused::WrongName, pin.clone());

    let explained = slot.explain(&handshake, false);

    assert_eq!(explained.kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(explained.to_string(), "the server's certificate is for another name");
    assert_eq!(
        refused_certificate(&explained),
        Some((CertProblem::WrongName, pin.clone()))
    );
    assert_eq!(
        slot.refine(io::ErrorKind::TimedOut.into()).kind(),
        io::ErrorKind::PermissionDenied
    );
}

#[test]
fn only_a_certificate_that_is_not_trusted_may_be_trusted_by_the_user() {
    let pin = CertPin::of_der(b"a certificate");

    for (refused, problem) in [
        (Refused::NotTrusted, Some(CertProblem::NotTrusted)),
        (Refused::WrongName, Some(CertProblem::WrongName)),
        (Refused::Expired, Some(CertProblem::Expired)),
        (Refused::Revoked, None),
        (Refused::Changed, None),
        (Refused::Other, None),
    ] {
        let slot = Slot::default();

        slot.set(refused, pin.clone());

        let error = slot.explain(&FtpError::SecureError(String::new()), false);

        assert_eq!(
            refused_certificate(&error),
            problem.map(|problem| (problem, pin.clone())),
            "{refused:?}"
        );
        assert_eq!(error.to_string(), refused.plain().to_string(), "{refused:?}");
    }

    assert_eq!(
        Refused::Changed.plain().to_string(),
        "the server's certificate is not the one trusted for this connection; the connection was refused"
    );
    assert_eq!(Refused::Changed.plain().kind(), io::ErrorKind::PermissionDenied);
}
