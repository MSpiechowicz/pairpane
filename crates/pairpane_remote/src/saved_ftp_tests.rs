//! Saved FTPS and FTP connections: what a record of either may hold, how the file keeps them, and that the server a record
//! leads to includes its protocol.

use std::io::ErrorKind;

use pairpane_core::model::{RemoteProtocol, SavedSite, SavedSiteInput, sites_file_bytes};
use pretty_assertions::assert_eq;

use crate::saved_tests::{DAMAGED, Rig, input, site};
use crate::{CertPin, new_site_id, same_server, site_from};

/// A good certificate pin as a record keeps it.
fn pin() -> String {
    CertPin::of_der(b"a certificate").to_hex()
}

/// What the dialog sends for a connection over `protocol`: no key file, no folder, a user.
fn over(protocol: RemoteProtocol) -> SavedSiteInput {
    SavedSiteInput {
        protocol,
        key_file: None,
        path: None,
        ..input("Files")
    }
}

fn made(input: SavedSiteInput) -> std::io::Result<SavedSite> {
    site_from(input, new_site_id().expect("id"), false)
}

fn refused(input: SavedSiteInput) -> String {
    let error = made(input).expect_err("refused");

    assert_eq!(error.kind(), ErrorKind::InvalidInput);

    error.to_string()
}

#[test]
fn an_ftps_or_ftp_connection_is_a_record_with_its_protocol_and_no_certificate() {
    for protocol in [RemoteProtocol::Ftps, RemoteProtocol::Ftp] {
        let record = made(SavedSiteInput {
            user: Some(" me@example.com ".to_owned()),
            keep_certificate: true,
            ..over(protocol)
        })
        .expect("a record");

        assert_eq!(record.protocol, protocol);
        assert_eq!(
            record.user.as_deref(),
            Some("me@example.com"),
            "an @ is part of the user, as FTP takes it"
        );
        assert_eq!(record.key_file, None);
        assert_eq!(record.certificate, None, "the page cannot give a certificate");
        assert_eq!(record.target().protocol, protocol);
        assert_eq!(record.target().key_file, None);
    }
}

#[test]
fn plain_ftp_is_accepted_only_when_the_input_says_so_and_only_for_plain_ftp() {
    for (protocol, accept, accepted) in [
        (RemoteProtocol::Ftp, true, true),
        (RemoteProtocol::Ftp, false, false),
        (RemoteProtocol::Ftps, true, false),
        (RemoteProtocol::Ftps, false, false),
        (RemoteProtocol::Sftp, true, false),
    ] {
        let record = made(SavedSiteInput {
            accept_plain: accept,
            ..over(protocol)
        })
        .expect("a record");

        assert_eq!(record.plain_accepted, accepted, "{protocol:?} {accept}");
    }
}

#[test]
fn an_ftps_or_ftp_connection_needs_a_user_and_has_no_key_file() {
    for protocol in [RemoteProtocol::Ftps, RemoteProtocol::Ftp] {
        for user in [None, Some("  ".to_owned())] {
            assert_eq!(
                refused(SavedSiteInput { user, ..over(protocol) }),
                "there is no user name"
            );
        }

        assert_eq!(
            refused(SavedSiteInput {
                user: Some("x".repeat(256)),
                ..over(protocol)
            }),
            "the user name is not valid"
        );
        assert_eq!(
            refused(SavedSiteInput {
                user: Some("a\nb".to_owned()),
                ..over(protocol)
            }),
            "the user name is not valid"
        );
        assert_eq!(
            refused(SavedSiteInput {
                key_file: Some("~/.ssh/id_work".to_owned()),
                ..over(protocol)
            }),
            "a key file is used with SFTP only"
        );
        assert_eq!(
            refused(SavedSiteInput {
                port: Some(0),
                ..over(protocol)
            }),
            "the port is not valid"
        );
    }

    // SFTP still has its default user.
    assert!(
        made(SavedSiteInput {
            user: None,
            ..over(RemoteProtocol::Sftp)
        })
        .is_ok()
    );
}

#[test]
fn an_address_that_cannot_be_a_certificate_name_is_for_plain_ftp_only() {
    let zoned = |protocol| SavedSiteInput {
        host: "fe80::1%eth0".to_owned(),
        ..over(protocol)
    };

    assert_eq!(
        refused(zoned(RemoteProtocol::Ftps)),
        "the host name cannot be used with FTPS"
    );
    assert!(made(zoned(RemoteProtocol::Ftp)).is_ok());
}

#[test]
fn the_same_server_is_the_same_protocol_too() {
    let sftp = made(over(RemoteProtocol::Sftp)).expect("a record");
    let ftps = SavedSite {
        protocol: RemoteProtocol::Ftps,
        ..sftp.clone()
    };
    let ftp = SavedSite {
        protocol: RemoteProtocol::Ftp,
        ..sftp.clone()
    };

    assert!(same_server(
        &ftps,
        &SavedSite {
            name: "Other".to_owned(),
            ..ftps.clone()
        }
    ));
    assert!(!same_server(&sftp, &ftps));
    assert!(!same_server(&ftps, &ftp));
    assert!(!same_server(&sftp, &ftp));
}

#[test]
fn what_is_kept_for_a_protocol_only_is_not_kept_for_another() {
    let rig = Rig::new();
    let ftps = made(over(RemoteProtocol::Ftps)).expect("a record");
    let ftp = SavedSite {
        name: "Plain".to_owned(),
        id: new_site_id().expect("id"),
        plain_accepted: true,
        ..made(over(RemoteProtocol::Ftp)).expect("a record")
    };
    let trusted = SavedSite {
        certificate: Some(pin()),
        ..ftps.clone()
    };
    let wrong: Vec<(&str, SavedSite)> = vec![
        (
            "a certificate on SFTP",
            SavedSite {
                certificate: Some(pin()),
                ..site("A")
            },
        ),
        (
            "a certificate on FTP",
            SavedSite {
                certificate: Some(pin()),
                ..ftp.clone()
            },
        ),
        (
            "an uppercase certificate",
            SavedSite {
                certificate: Some(pin().to_uppercase()),
                ..ftps.clone()
            },
        ),
        (
            "a short certificate",
            SavedSite {
                certificate: Some(pin()[1..].to_owned()),
                ..ftps.clone()
            },
        ),
        (
            "a certificate that is not hexadecimal",
            SavedSite {
                certificate: Some("x".repeat(64)),
                ..ftps.clone()
            },
        ),
        (
            "a certificate with fingerprint colons",
            SavedSite {
                certificate: Some(CertPin::of_der(b"a certificate").fingerprint()),
                ..ftps.clone()
            },
        ),
        (
            "plain acceptance on FTPS",
            SavedSite {
                plain_accepted: true,
                ..ftps.clone()
            },
        ),
        (
            "plain acceptance on SFTP",
            SavedSite {
                plain_accepted: true,
                ..site("B")
            },
        ),
        (
            "a password for plain FTP",
            SavedSite {
                has_password: true,
                ..ftp.clone()
            },
        ),
        (
            "a key file for FTPS",
            SavedSite {
                key_file: Some("~/.ssh/id_work".to_owned()),
                ..ftps.clone()
            },
        ),
        (
            "a user that FTP cannot use",
            SavedSite {
                user: None,
                ..ftps.clone()
            },
        ),
    ];

    for (what, record) in wrong {
        let error = rig.book.put(record).expect_err(what);

        assert_eq!(error.kind(), ErrorKind::InvalidInput, "{what}");
        assert!(!rig.file().exists(), "{what}");
    }

    // A password is kept for FTPS, a pin only for FTPS, and plain FTP has neither and needs no acceptance to be a record.
    for good in [
        trusted,
        SavedSite {
            has_password: true,
            ..ftps.clone()
        },
        ftp.clone(),
        SavedSite {
            id: new_site_id().expect("id"),
            name: "Not accepted".to_owned(),
            plain_accepted: false,
            ..ftp.clone()
        },
    ] {
        rig.book.put(good.clone()).expect("kept");
        assert_eq!(rig.book.get(&good.id).expect("got"), good);
    }
}

#[test]
fn a_file_with_an_ftps_or_ftp_record_is_version_2_and_one_with_none_stays_version_1() {
    let rig = Rig::new();
    let sftp = site("Work");

    rig.book.put(sftp.clone()).expect("saved");

    assert!(
        String::from_utf8(rig.bytes())
            .expect("text")
            .starts_with("{\"version\":1,")
    );

    let trusted = SavedSite {
        certificate: Some(pin()),
        name: "Files".to_owned(),
        id: new_site_id().expect("id"),
        ..made(over(RemoteProtocol::Ftps)).expect("a record")
    };

    rig.book.put(trusted.clone()).expect("saved");

    let text = String::from_utf8(rig.bytes()).expect("text");

    assert!(text.starts_with("{\"version\":2,"), "{text}");
    assert!(text.contains("\"protocol\":\"ftps\"") && text.contains(&format!("\"certificate\":\"{}\"", pin())));
    assert_eq!(rig.book.list().expect("listed"), vec![trusted.clone(), sftp.clone()]);

    // Forgetting the others does not take the file back to version 1 while an FTPS record is in it; forgetting it does.
    rig.book.remove(&sftp.id).expect("removed");
    assert!(
        String::from_utf8(rig.bytes())
            .expect("text")
            .starts_with("{\"version\":2,")
    );
    rig.book.put(sftp.clone()).expect("saved");
    rig.book.remove(&trusted.id).expect("removed");
    assert!(
        String::from_utf8(rig.bytes())
            .expect("text")
            .starts_with("{\"version\":1,")
    );
    assert_eq!(rig.book.list().expect("listed"), vec![sftp]);
}

#[test]
fn a_file_with_a_record_that_the_app_would_not_make_is_damaged_and_left_alone() {
    let ftps = made(over(RemoteProtocol::Ftps)).expect("a record");
    let ftp = made(over(RemoteProtocol::Ftp)).expect("a record");

    for (what, record) in [
        (
            "a password of a plain FTP connection",
            SavedSite {
                has_password: true,
                ..ftp.clone()
            },
        ),
        (
            "a certificate that is not a pin",
            SavedSite {
                certificate: Some("not a pin".to_owned()),
                ..ftps.clone()
            },
        ),
        (
            "a certificate of a plain FTP connection",
            SavedSite {
                certificate: Some(pin()),
                ..ftp.clone()
            },
        ),
        (
            "an acceptance of plain FTP on FTPS",
            SavedSite {
                plain_accepted: true,
                ..ftps.clone()
            },
        ),
    ] {
        let rig = Rig::new();

        rig.write(&sites_file_bytes(&[record]).expect("bytes"));

        assert_eq!(rig.book.list().expect_err(what).to_string(), DAMAGED, "{what}");
        rig.assert_unusable(DAMAGED);
    }

    // A record of plain FTP that was not accepted is one the app made; it is not used, but it is not damaged.
    let rig = Rig::new();

    rig.write(&sites_file_bytes(std::slice::from_ref(&ftp)).expect("bytes"));
    assert_eq!(rig.book.list().expect("listed"), vec![ftp]);
}
