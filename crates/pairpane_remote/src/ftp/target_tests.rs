use std::io;

use pairpane_core::model::{ConnectTarget, RemoteProtocol};
use pretty_assertions::assert_eq;

use super::{FTP_PORT, FtpTarget, check};
use crate::site::SiteKey;

fn input(protocol: RemoteProtocol, host: &str, port: Option<u16>, user: Option<&str>) -> ConnectTarget {
    ConnectTarget {
        host: host.to_owned(),
        port,
        user: user.map(str::to_owned),
        key_file: None,
        protocol,
    }
}

fn ftps(host: &str, user: Option<&str>) -> ConnectTarget {
    input(RemoteProtocol::Ftps, host, None, user)
}

fn refused(target: &ConnectTarget) -> io::Error {
    check(target).expect_err("refused")
}

#[test]
fn the_port_is_21_unless_one_is_given_and_the_host_and_user_are_trimmed() {
    let default = check(&ftps("  files.example ", Some(" me "))).expect("a target");

    assert_eq!(
        default,
        FtpTarget {
            protocol: RemoteProtocol::Ftps,
            host: "files.example".to_owned(),
            port: FTP_PORT,
            user: "me".to_owned(),
        }
    );

    let other = check(&input(RemoteProtocol::Ftp, "files.example", Some(2121), Some("me"))).expect("a target");

    assert_eq!(other.port, 2121);
    assert_eq!(other.protocol, RemoteProtocol::Ftp);
}

#[test]
fn the_label_names_the_protocol_the_user_and_a_port_that_is_not_21() {
    let label = |protocol, host, port| {
        check(&input(protocol, host, port, Some("me")))
            .expect("a target")
            .label()
    };

    assert_eq!(
        label(RemoteProtocol::Ftps, "files.example", None),
        "ftps://me@files.example"
    );
    assert_eq!(
        label(RemoteProtocol::Ftps, "files.example", Some(21)),
        "ftps://me@files.example"
    );
    assert_eq!(
        label(RemoteProtocol::Ftp, "files.example", Some(2121)),
        "ftp://me@files.example:2121"
    );
    assert_eq!(label(RemoteProtocol::Ftp, "::1", None), "ftp://me@[::1]");
}

#[test]
fn a_user_is_required_and_may_hold_an_at_sign() {
    for user in [None, Some(""), Some("   ")] {
        let error = refused(&ftps("files.example", user));

        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(error.to_string(), "there is no user name");
    }

    let target = check(&ftps("files.example", Some("me@corp.example"))).expect("a target");

    assert_eq!(target.user, "me@corp.example");
    assert_eq!(target.label(), "ftps://me@corp.example@files.example");

    for user in ["a\nb", "a\rb", "a\0b", &"x".repeat(256)] {
        assert_eq!(
            refused(&ftps("files.example", Some(user))).to_string(),
            "the user name is not valid"
        );
    }

    assert!(check(&ftps("files.example", Some(&"x".repeat(255)))).is_ok());
}

#[test]
fn the_user_name_is_not_in_what_a_refusal_says() {
    let error = refused(&ftps("files.example", Some("secret\nuser")));

    assert!(!error.to_string().contains("secret"));
}

#[test]
fn a_key_file_is_for_sftp_only() {
    let mut target = ftps("files.example", Some("me"));

    target.key_file = Some("/home/me/.ssh/id_work".to_owned());

    let error = refused(&target);

    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    assert_eq!(error.to_string(), "a key file is used with SFTP only");

    target.key_file = Some("  ".to_owned());
    assert!(check(&target).is_ok());
}

#[test]
fn a_port_of_0_and_a_host_that_is_not_valid_are_refused() {
    assert_eq!(
        refused(&input(RemoteProtocol::Ftp, "files.example", Some(0), Some("me"))).to_string(),
        "the port is not valid"
    );

    for host in ["", "  ", "-oProxyCommand=x", "a b", "a/b", "a*b"] {
        let error = refused(&ftps(host, Some("me")));

        assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{host}");
        assert_eq!(error.to_string(), "the host name is not valid", "{host}");
    }
}

#[test]
fn an_address_with_a_zone_cannot_be_a_certificate_name_but_plain_ftp_takes_it() {
    let error = refused(&ftps("fe80::1%eth0", Some("me")));

    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    assert_eq!(error.to_string(), "the host name cannot be used with FTPS");

    assert!(check(&input(RemoteProtocol::Ftp, "fe80::1%eth0", None, Some("me"))).is_ok());
    assert!(check(&ftps("127.0.0.1", Some("me"))).is_ok());
    assert!(check(&ftps("::1", Some("me"))).is_ok());
}

#[test]
fn an_sftp_target_is_not_an_ftp_target() {
    let error = refused(&input(RemoteProtocol::Sftp, "files.example", None, Some("me")));

    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
}

#[test]
fn anonymous_users_are_told_by_name_in_any_case() {
    let user = |name: &str| check(&ftps("files.example", Some(name))).expect("a target");

    assert!(user("anonymous").anonymous());
    assert!(user("Anonymous").anonymous());
    assert!(user("FTP").anonymous());
    assert!(!user("anonymous2").anonymous());
    assert!(!user("me").anonymous());
}

#[test]
fn a_site_is_the_protocol_user_host_and_port_and_the_host_is_not_case_sensitive() {
    let key = |protocol, host: &str, user: &str, port| {
        SiteKey::ftp(&check(&input(protocol, host, port, Some(user))).expect("a target"))
    };
    let base = key(RemoteProtocol::Ftps, "files.example", "me", None);

    assert_eq!(base, key(RemoteProtocol::Ftps, "FILES.example", "me", Some(21)));
    assert_ne!(base, key(RemoteProtocol::Ftp, "files.example", "me", None));
    assert_ne!(base, key(RemoteProtocol::Ftps, "files.example", "you", None));
    assert_ne!(base, key(RemoteProtocol::Ftps, "files.example", "Me", None));
    assert_ne!(base, key(RemoteProtocol::Ftps, "files.example", "me", Some(2121)));
}
