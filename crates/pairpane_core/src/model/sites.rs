use std::io;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::remote::{ConnectOutcome, ConnectTarget, RemoteProtocol};

/// A server connection the user saved: what the Connect dialog collects, under a name. A password is never part of it:
/// it is kept in the system keychain, and `has_password` only says that there is one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct SavedSite {
    /// 32 lowercase hexadecimal digits, made when the connection is first saved and never changed.
    pub id: String,
    /// What the user calls it; unique among the saved connections, ignoring case.
    pub name: String,
    pub host: String,
    /// The port; `null` for the one the configuration gives, or 22.
    pub port: Option<u16>,
    /// The user name; `null` for the one the configuration gives, or the name of the local user.
    pub user: Option<String>,
    /// The private key file to try first; `null` for the configured and the default keys.
    pub key_file: Option<String>,
    /// The folder to open, an absolute path on the server; `null` for the home folder.
    pub path: Option<String>,
    /// A password for this connection is in the system keychain.
    pub has_password: bool,
}

impl SavedSite {
    /// Where to connect: the saved host, port, user and key file as a [`ConnectTarget`], over SFTP (the only protocol that is saved).
    pub fn target(&self) -> ConnectTarget {
        ConnectTarget {
            host: self.host.clone(),
            port: self.port,
            user: self.user.clone(),
            key_file: self.key_file.clone(),
            protocol: RemoteProtocol::Sftp,
        }
    }
}

/// A saved connection as the Connect dialog sends it to be kept. Not checked yet: the app trims and validates it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct SavedSiteInput {
    /// The connection to change; `null` for a new one.
    pub id: Option<String>,
    pub name: String,
    pub host: String,
    pub port: Option<u16>,
    pub user: Option<String>,
    pub key_file: Option<String>,
    pub path: Option<String>,
    /// Whether a password that is saved stays when the connection is changed; ignored for a new connection. A change
    /// of host, port or user removes the saved password whatever this says.
    pub keep_password: bool,
}

/// The saved connections, for the Connect dialog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SavedSites {
    /// In name order, ignoring case.
    pub sites: Vec<SavedSite>,
    /// Why none are shown or they cannot be changed (a file that is damaged or from a newer version, no settings folder);
    /// `null` when all is well.
    pub problem: Option<String>,
    /// Whether the system has a keychain a password can be kept in.
    pub keychain: bool,
}

/// The answer of `remote_connect_saved`: that of `remote_connect`, and what happened to the saved connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SavedConnectOutcome {
    pub outcome: ConnectOutcome,
    /// The saved connection as it is now (its `has_password` may have changed); `null` when it is no longer saved.
    pub site: Option<SavedSite>,
    /// What happened to the password that the user should know, in words; `null` when nothing did.
    pub note: Option<String>,
}

/// What the binding of a server (see [`server_binding`]) is hashed under, so that it is of no other use.
const BINDING_CONTEXT: &str = "pairpane 2026 saved connection server binding";

/// A short name of the server a saved connection leads to, for the keychain entry of its password: 32 lowercase
/// hexadecimal digits of a hash of the fields [`SavedSite`]s are compared by (the host with its ASCII case ignored, the port
/// as given, `null` too, and the user). A record whose host, port or user were changed (in its file, by hand) has another
/// binding and so finds no password: the one saved for the old server is never given to the new one. The id, the name, the
/// key file, the folder and `has_password` are not part of it. The hash is not secret; it only tells servers apart.
pub fn server_binding(site: &SavedSite) -> String {
    let mut hasher = blake3::Hasher::new_derive_key(BINDING_CONTEXT);

    bound(&mut hasher, site.host.to_ascii_lowercase().as_bytes());

    match site.port {
        None => hasher.update(&[0]),
        Some(port) => hasher.update(&[1]).update(&port.to_be_bytes()),
    };

    match &site.user {
        None => hasher.update(&[0]),
        Some(user) => bound(hasher.update(&[1]), user.as_bytes()),
    };

    hasher.finalize().to_hex()[..32].to_owned()
}

/// A field of the binding, with its length first so that where one ends and the next begins cannot be moved.
fn bound<'a>(hasher: &'a mut blake3::Hasher, field: &[u8]) -> &'a mut blake3::Hasher {
    hasher.update(&(field.len() as u64).to_be_bytes()).update(field)
}

/// The version of the file of saved connections that this version of the app reads and writes.
pub const SITES_FILE_VERSION: u64 = 1;

/// Why the bytes of a file of saved connections cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SitesFileError {
    /// Not JSON of the shape this version writes: bad syntax, an unknown field, a wrong type or version 0.
    Damaged,
    /// Written by a newer version of the app (its `version` is higher than [`SITES_FILE_VERSION`]).
    Newer,
}

/// What a file of saved connections is checked against first: its version, whatever else it holds (a newer version may
/// have more).
#[derive(Deserialize)]
struct SitesFileHead {
    version: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SitesFileBody {
    #[allow(dead_code, reason = "read to be refused when it is wrong; the head has judged it")]
    version: u64,
    sites: Vec<SavedSite>,
}

/// The records of a file of saved connections, as stored (not checked beyond their shape: the caller checks each).
pub fn read_sites_file(bytes: &[u8]) -> Result<Vec<SavedSite>, SitesFileError> {
    let head: SitesFileHead = serde_json::from_slice(bytes).map_err(|_| SitesFileError::Damaged)?;

    if head.version > SITES_FILE_VERSION {
        return Err(SitesFileError::Newer);
    }

    if head.version != SITES_FILE_VERSION {
        return Err(SitesFileError::Damaged);
    }

    let body: SitesFileBody = serde_json::from_slice(bytes).map_err(|_| SitesFileError::Damaged)?;

    Ok(body.sites)
}

/// The text of a file of saved connections: the version and one line per record, so that a record can be removed by hand.
pub fn sites_file_bytes(sites: &[SavedSite]) -> io::Result<Vec<u8>> {
    let mut text = format!("{{\"version\":{SITES_FILE_VERSION},\"sites\":[");

    for (index, site) in sites.iter().enumerate() {
        let record = serde_json::to_string(site).map_err(|_| io::Error::other("the records cannot be written"))?;

        text.push_str(if index == 0 { "\n  " } else { ",\n  " });
        text.push_str(&record);
    }

    text.push_str(if sites.is_empty() { "]}\n" } else { "\n]}\n" });

    Ok(text.into_bytes())
}

#[cfg(test)]
mod tests {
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
        }
    }

    fn wire() -> serde_json::Value {
        json!({
            "id": "0123456789abcdef0123456789abcdef", "name": "Work", "host": "files.example", "port": 2222,
            "user": "me", "keyFile": "~/.ssh/id_work", "path": "/srv", "hasPassword": true
        })
    }

    #[test]
    fn a_saved_site_is_camel_case_and_round_trips() {
        assert_eq!(serde_json::to_value(site()).expect("serializable"), wire());
        assert_eq!(serde_json::from_value::<SavedSite>(wire()).expect("readable"), site());
    }

    #[test]
    fn an_unknown_field_is_refused_in_a_site_and_an_input() {
        let mut extra = wire();
        extra["password"] = json!("correct horse");

        assert!(serde_json::from_value::<SavedSite>(extra).is_err());

        let input = json!({
            "id": null, "name": "Work", "host": "h", "port": null, "user": null, "keyFile": null, "path": null,
            "keepPassword": false
        });
        let mut extra = input.clone();
        extra["password"] = json!("correct horse");

        assert!(serde_json::from_value::<SavedSiteInput>(input).is_ok());
        assert!(serde_json::from_value::<SavedSiteInput>(extra).is_err());
    }

    #[test]
    fn target_is_an_sftp_connection_with_the_saved_fields() {
        assert_eq!(
            site().target(),
            ConnectTarget {
                host: "files.example".to_owned(),
                port: Some(2222),
                user: Some("me".to_owned()),
                key_file: Some("~/.ssh/id_work".to_owned()),
                protocol: RemoteProtocol::Sftp,
            }
        );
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

    #[test]
    fn the_file_is_one_record_per_line_and_reads_back() {
        let second = SavedSite {
            id: "ffffffffffffffffffffffffffffffff".to_owned(),
            name: "Home".to_owned(),
            ..site()
        };
        let bytes = sites_file_bytes(&[site(), second.clone()]).expect("written");
        let text = String::from_utf8(bytes.clone()).expect("text");

        assert_eq!(text.lines().count(), 4);
        assert!(text.starts_with("{\"version\":1,\"sites\":[\n  {\"id\":"), "{text}");
        assert_eq!(read_sites_file(&bytes), Ok(vec![site(), second]));
        assert_eq!(
            sites_file_bytes(&[]).expect("written"),
            b"{\"version\":1,\"sites\":[]}\n".to_vec()
        );
        assert_eq!(read_sites_file(b"{\"version\":1,\"sites\":[]}\n"), Ok(Vec::new()));
    }

    #[test]
    fn a_file_that_is_not_ours_is_damaged_and_a_newer_one_is_told_apart() {
        let mut extra = wire();
        extra["password"] = json!("correct horse");

        for damaged in [
            "".to_owned(),
            "not json".to_owned(),
            r#"{"version":0,"sites":[]}"#.to_owned(),
            r#"{"version":"1","sites":[]}"#.to_owned(),
            r#"{"version":1}"#.to_owned(),
            r#"{"version":1,"sites":[],"more":true}"#.to_owned(),
            json!({ "version": 1, "sites": [extra] }).to_string(),
        ] {
            assert_eq!(
                read_sites_file(damaged.as_bytes()),
                Err(SitesFileError::Damaged),
                "{damaged}"
            );
        }

        // A newer version may have other fields, and is not read for them.
        assert_eq!(
            read_sites_file(br#"{"version":2,"sites":[],"groups":[1]}"#),
            Err(SitesFileError::Newer)
        );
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
        // case of the host (it is the same server).
        for same in [
            bound(&|s| s.id = "f".repeat(32)),
            bound(&|s| s.name = "Other".to_owned()),
            bound(&|s| s.key_file = None),
            bound(&|s| s.path = None),
            bound(&|s| s.has_password = false),
            bound(&|s| s.host = "FILES.Example".to_owned()),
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
}
