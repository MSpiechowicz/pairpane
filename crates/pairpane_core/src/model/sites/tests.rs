use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;
use crate::model::SiteId;

fn site() -> SavedSite {
    SavedSite {
        id: "0123456789abcdef0123456789abcdef".to_owned(),
        name: "Work".to_owned(),
        host: "files.example".to_owned(),
        port: Some(2222),
        user: Some("me".to_owned()),
        key_file: Some("~/.ssh/id_work".to_owned()),
        path: Some("/srv".to_owned()),
        has_password: true,
        protocol: RemoteProtocol::Sftp,
        certificate: None,
        plain_accepted: false,
    }
}

fn ftps() -> SavedSite {
    SavedSite {
        protocol: RemoteProtocol::Ftps,
        key_file: None,
        certificate: Some("ab".repeat(32)),
        ..site()
    }
}

fn ftp() -> SavedSite {
    SavedSite {
        protocol: RemoteProtocol::Ftp,
        key_file: None,
        has_password: false,
        plain_accepted: true,
        ..site()
    }
}

fn wire() -> serde_json::Value {
    json!({
        "id": "0123456789abcdef0123456789abcdef", "name": "Work", "host": "files.example", "port": 2222,
        "user": "me", "keyFile": "~/.ssh/id_work", "path": "/srv", "hasPassword": true,
        "protocol": "sftp", "certificate": null, "plainAccepted": false
    })
}

/// A record as version 1 wrote it: the fields before the protocol.
fn wire_v1() -> serde_json::Value {
    let mut record = wire();
    let fields = record.as_object_mut().expect("an object");

    for added in ["protocol", "certificate", "plainAccepted"] {
        fields.remove(added);
    }

    record
}

fn input() -> serde_json::Value {
    json!({
        "id": null, "name": "Work", "host": "h", "port": null, "user": null, "keyFile": null, "path": null,
        "keepPassword": false, "protocol": "ftps", "acceptPlain": true, "keepCertificate": true
    })
}

#[test]
fn a_saved_site_is_camel_case_and_round_trips() {
    assert_eq!(serde_json::to_value(site()).expect("serializable"), wire());
    assert_eq!(serde_json::from_value::<SavedSite>(wire()).expect("readable"), site());

    let mut pinned = wire();
    pinned["protocol"] = json!("ftps");
    pinned["certificate"] = json!("ab".repeat(32));

    assert_eq!(
        serde_json::from_value::<SavedSite>(pinned.clone()).expect("readable"),
        SavedSite {
            protocol: RemoteProtocol::Ftps,
            certificate: Some("ab".repeat(32)),
            ..site()
        }
    );
    assert_eq!(
        serde_json::to_value(ftps()).expect("serializable")["plainAccepted"],
        json!(false)
    );
}

#[test]
fn a_saved_site_needs_all_its_fields_and_knows_no_others() {
    // A `null` may be left out, as for every field that can be one; the rest may not.
    for missing in ["protocol", "plainAccepted"] {
        let mut record = wire();

        record.as_object_mut().expect("an object").remove(missing);

        assert!(serde_json::from_value::<SavedSite>(record).is_err(), "{missing}");
    }

    let mut unknown = wire();
    unknown["password"] = json!("correct horse");

    assert!(serde_json::from_value::<SavedSite>(unknown).is_err());

    let mut other = wire();
    other["protocol"] = json!("scp");

    assert!(serde_json::from_value::<SavedSite>(other).is_err());
}

#[test]
fn an_input_leaves_out_what_an_sftp_connection_does_not_need_and_refuses_what_is_not_its() {
    let sftp = json!({
        "id": null, "name": "Work", "host": "h", "port": null, "user": null, "keyFile": null, "path": null,
        "keepPassword": false
    });
    let read = serde_json::from_value::<SavedSiteInput>(sftp.clone()).expect("readable");

    assert_eq!(read.protocol, RemoteProtocol::Sftp);
    assert!(!read.accept_plain);
    assert!(!read.keep_certificate);

    let read = serde_json::from_value::<SavedSiteInput>(input()).expect("readable");

    assert_eq!(read.protocol, RemoteProtocol::Ftps);
    assert!(read.accept_plain);
    assert!(read.keep_certificate);

    // The page can keep a certificate, never give one.
    for refused in ["password", "certificate", "plainAccepted", "hasPassword"] {
        let mut extra = input();
        extra[refused] = json!("ab".repeat(32));

        assert!(serde_json::from_value::<SavedSiteInput>(extra).is_err(), "{refused}");
    }
}

#[test]
fn target_is_a_connection_with_the_saved_protocol_and_fields() {
    for protocol in [RemoteProtocol::Sftp, RemoteProtocol::Ftps, RemoteProtocol::Ftp] {
        assert_eq!(
            SavedSite { protocol, ..site() }.target(),
            ConnectTarget {
                host: "files.example".to_owned(),
                port: Some(2222),
                user: Some("me".to_owned()),
                key_file: Some("~/.ssh/id_work".to_owned()),
                protocol,
            }
        );
    }
}

#[test]
fn sites_and_the_connect_outcome_nest_their_tagged_parts() {
    let sites = SavedSites {
        sites: vec![site()],
        problem: None,
        keychain: true,
    };
    let outcome = SavedConnectOutcome {
        outcome: ConnectOutcome::Connected {
            site: SiteId(3),
            label: "me@files.example".to_owned(),
            home: "/home/me".to_owned(),
        },
        site: Some(site()),
        note: Some("The password was saved in the system keychain.".to_owned()),
    };

    assert_eq!(
        serde_json::to_value(sites).expect("serializable"),
        json!({ "sites": [wire()], "problem": null, "keychain": true })
    );
    assert_eq!(
        serde_json::to_value(outcome).expect("serializable"),
        json!({
            "outcome": { "kind": "connected", "site": 3, "label": "me@files.example", "home": "/home/me" },
            "site": wire(),
            "note": "The password was saved in the system keychain."
        })
    );
}

fn second() -> SavedSite {
    SavedSite {
        id: "ffffffffffffffffffffffffffffffff".to_owned(),
        name: "Home".to_owned(),
        ..site()
    }
}

#[test]
fn a_list_of_sftp_connections_is_written_as_version_1_as_it_always_was() {
    let bytes = sites_file_bytes(&[site(), second()]).expect("written");
    let text = String::from_utf8(bytes.clone()).expect("text");
    let line = |id: &str, name: &str| {
        format!(
            "{{\"id\":\"{id}\",\"name\":\"{name}\",\"host\":\"files.example\",\"port\":2222,\"user\":\"me\",\
             \"keyFile\":\"~/.ssh/id_work\",\"path\":\"/srv\",\"hasPassword\":true}}"
        )
    };

    // Byte for byte what the version before wrote, so that it still reads and changes the file.
    assert_eq!(
        text,
        format!(
            "{{\"version\":1,\"sites\":[\n  {},\n  {}\n]}}\n",
            line("0123456789abcdef0123456789abcdef", "Work"),
            line("ffffffffffffffffffffffffffffffff", "Home")
        )
    );
    assert_eq!(read_sites_file(&bytes), Ok(vec![site(), second()]));
    assert_eq!(
        sites_file_bytes(&[]).expect("written"),
        b"{\"version\":1,\"sites\":[]}\n".to_vec()
    );
    assert_eq!(read_sites_file(b"{\"version\":1,\"sites\":[]}\n"), Ok(Vec::new()));
}

#[test]
fn one_ftp_or_ftps_connection_makes_the_file_version_2_and_it_reads_back() {
    for other in [ftps(), ftp()] {
        let bytes = sites_file_bytes(&[site(), other.clone(), second()]).expect("written");
        let text = String::from_utf8(bytes.clone()).expect("text");

        assert_eq!(text.lines().count(), 5);
        assert!(text.starts_with("{\"version\":2,\"sites\":[\n  {\"id\":"), "{text}");
        assert!(
            text.contains("\"protocol\":\"sftp\",\"certificate\":null,\"plainAccepted\":false"),
            "{text}"
        );
        assert_eq!(read_sites_file(&bytes), Ok(vec![site(), other, second()]));
    }
}

#[test]
fn an_sftp_connection_that_is_not_what_version_1_holds_makes_the_file_version_2() {
    // Not written by this version, but a record must never lose what it holds by being written as version 1.
    for odd in [
        SavedSite {
            certificate: Some("ab".repeat(32)),
            ..site()
        },
        SavedSite {
            plain_accepted: true,
            ..site()
        },
    ] {
        let bytes = sites_file_bytes(std::slice::from_ref(&odd)).expect("written");

        assert!(bytes.starts_with(b"{\"version\":2,"));
        assert_eq!(read_sites_file(&bytes), Ok(vec![odd]));
    }
}

#[test]
fn a_version_1_file_reads_as_sftp_connections() {
    let file = json!({ "version": 1, "sites": [wire_v1()] }).to_string();

    assert_eq!(read_sites_file(file.as_bytes()), Ok(vec![site()]));
}

#[test]
fn a_file_that_is_not_ours_is_damaged_and_a_newer_one_is_told_apart() {
    let mut extra = wire();
    extra["password"] = json!("correct horse");

    let mut extra_v1 = wire_v1();
    extra_v1["password"] = json!("correct horse");

    let mut v2_without = wire();
    v2_without.as_object_mut().expect("an object").remove("plainAccepted");

    let mut v2_unknown = wire();
    v2_unknown["groups"] = json!([1]);

    let mut v2_protocol = wire();
    v2_protocol["protocol"] = json!("scp");

    let mut v1_with_protocol = wire_v1();
    v1_with_protocol["protocol"] = json!("ftp");

    let mut v1_with_certificate = wire_v1();
    v1_with_certificate["certificate"] = json!(null);

    for damaged in [
        "".to_owned(),
        "not json".to_owned(),
        r#"{"version":0,"sites":[]}"#.to_owned(),
        r#"{"version":"1","sites":[]}"#.to_owned(),
        r#"{"version":1}"#.to_owned(),
        r#"{"version":2}"#.to_owned(),
        r#"{"version":1,"sites":[],"more":true}"#.to_owned(),
        r#"{"version":2,"sites":[],"more":true}"#.to_owned(),
        json!({ "version": 1, "sites": [extra_v1] }).to_string(),
        json!({ "version": 2, "sites": [extra] }).to_string(),
        // A version 1 record has none of what version 2 added, and a version 2 record all of it.
        json!({ "version": 1, "sites": [v1_with_protocol] }).to_string(),
        json!({ "version": 1, "sites": [v1_with_certificate] }).to_string(),
        json!({ "version": 1, "sites": [wire()] }).to_string(),
        json!({ "version": 2, "sites": [wire_v1()] }).to_string(),
        json!({ "version": 2, "sites": [v2_without] }).to_string(),
        json!({ "version": 2, "sites": [v2_unknown] }).to_string(),
        json!({ "version": 2, "sites": [v2_protocol] }).to_string(),
    ] {
        assert_eq!(
            read_sites_file(damaged.as_bytes()),
            Err(SitesFileError::Damaged),
            "{damaged}"
        );
    }

    // A newer version may have other fields, and is not read for them.
    assert_eq!(
        read_sites_file(br#"{"version":3,"sites":[],"groups":[1]}"#),
        Err(SitesFileError::Newer)
    );
    assert_eq!(read_sites_file(br#"{"version":99}"#), Err(SitesFileError::Newer));
    assert_eq!(SITES_FILE_VERSION, 2);
}

#[test]
fn the_binding_is_of_the_server_alone_and_does_not_mix_up_where_a_field_ends() {
    let bound = |change: &dyn Fn(&mut SavedSite)| {
        let mut changed = site();

        change(&mut changed);

        server_binding(&changed)
    };
    let base = server_binding(&site());

    // Pinned: another value would leave every saved password where it cannot be found.
    assert_eq!(base, "c1910b4ed034a65ca71cc476da288c74");
    assert_eq!(
        base.len(),
        32,
        "128 bits: too many to search for a server with the same binding"
    );
    assert!(base.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')), "{base}");

    // What the record is called, where it keeps things and whether it has a password do not matter, nor does the
    // case of the host (it is the same server), nor what is trusted or accepted for it.
    for same in [
        bound(&|s| s.id = "f".repeat(32)),
        bound(&|s| s.name = "Other".to_owned()),
        bound(&|s| s.key_file = None),
        bound(&|s| s.path = None),
        bound(&|s| s.has_password = false),
        bound(&|s| s.host = "FILES.Example".to_owned()),
        bound(&|s| s.certificate = Some("ab".repeat(32))),
        bound(&|s| s.plain_accepted = true),
    ] {
        assert_eq!(same, base);
    }

    // The host, the port (also given or not) and the user do, and a letter that is not ASCII is another letter.
    let others = [
        bound(&|s| s.host = "other.example".to_owned()),
        bound(&|s| s.host = "files.exampl\u{e9}".to_owned()),
        bound(&|s| s.port = Some(2223)),
        bound(&|s| s.port = None),
        bound(&|s| s.user = Some("you".to_owned())),
        bound(&|s| s.user = Some(String::new())),
        bound(&|s| s.user = None),
        // The end of the host and the start of the user cannot be moved.
        bound(&|s| {
            s.host = "files.examplem".to_owned();
            s.user = Some("e".to_owned());
        }),
    ];

    for (index, other) in others.iter().enumerate() {
        assert_ne!(*other, base, "{index}");
        assert!(!others[..index].contains(other), "{index}");
    }
}

#[test]
fn the_protocol_is_part_of_the_binding_of_ftps_and_ftp_only() {
    let with = |protocol: RemoteProtocol, change: &dyn Fn(&mut SavedSite)| {
        let mut changed = SavedSite { protocol, ..site() };

        change(&mut changed);

        server_binding(&changed)
    };
    let sftp = with(RemoteProtocol::Sftp, &|_| {});
    let ftps = with(RemoteProtocol::Ftps, &|_| {});
    let ftp = with(RemoteProtocol::Ftp, &|_| {});

    // Pinned, like the one of SFTP: another value would leave the passwords saved for FTPS where they cannot be found.
    assert_eq!(sftp, "c1910b4ed034a65ca71cc476da288c74");
    assert_eq!(ftps, "7664d36a13793bea3b6ff62684a30bcb");
    assert_eq!(ftp, "d8ed08c9859ce77bae66d37badc393be");
    assert_ne!(sftp, ftps);
    assert_ne!(sftp, ftp);
    assert_ne!(ftps, ftp);

    // The same server and user over FTPS and over SFTP are not the same server, whatever else is changed.
    for (index, change) in [
        &(|s: &mut SavedSite| s.user = None) as &dyn Fn(&mut SavedSite),
        &|s| s.port = None,
        &|s| s.host = "files.examplem".to_owned(),
        // Looks like the tag of FTPS after a user that is empty: a user is length-prefixed, so it is not.
        &|s| s.user = Some("\u{2}".to_owned()),
        &|s| s.user = Some("ftps".to_owned()),
    ]
    .into_iter()
    .enumerate()
    {
        assert_ne!(
            with(RemoteProtocol::Sftp, change),
            with(RemoteProtocol::Ftps, change),
            "{index}"
        );
        assert_ne!(
            with(RemoteProtocol::Ftps, change),
            with(RemoteProtocol::Ftp, change),
            "{index}"
        );
    }

    // Where the user ends and the protocol begins cannot be moved: an FTPS connection of the user `x` is not an SFTP one
    // of a user that is `x` and the bytes of the tag.
    let tag = [&[2u8][..], &4u64.to_be_bytes()[..], b"ftps"].concat();
    let user_with_tag = format!("x{}", String::from_utf8(tag).expect("text"));

    assert_ne!(
        with(RemoteProtocol::Ftps, &|s| s.user = Some("x".to_owned())),
        with(RemoteProtocol::Sftp, &|s| s.user = Some(user_with_tag.clone())),
    );
}
