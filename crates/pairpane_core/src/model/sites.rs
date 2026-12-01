use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::remote::{ConnectOutcome, ConnectTarget, RemoteProtocol};

mod file;

pub use file::{SITES_FILE_VERSION, SitesFileError, read_sites_file, sites_file_bytes};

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
    /// The protocol the connection speaks.
    pub protocol: RemoteProtocol,
    /// For FTPS: the fingerprint of the server's certificate the user chose to trust for this connection (the SHA-256 of
    /// its DER encoding, 64 lowercase hexadecimal digits) although the system does not; `null` for none.
    pub certificate: Option<String>,
    /// For FTP: the user agreed to connect without encryption, for this server and user.
    pub plain_accepted: bool,
}

impl SavedSite {
    /// Where to connect: the saved protocol, host, port, user and key file as a [`ConnectTarget`].
    pub fn target(&self) -> ConnectTarget {
        ConnectTarget {
            host: self.host.clone(),
            port: self.port,
            user: self.user.clone(),
            key_file: self.key_file.clone(),
            protocol: self.protocol,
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
    /// The protocol of the connection; SFTP when left out.
    #[serde(default)]
    pub protocol: RemoteProtocol,
    /// For plain FTP: the user ticked "Connect without encryption". A new plain FTP connection is not saved without it;
    /// one that is changed keeps its acceptance while its protocol, host, port and user stay.
    #[serde(default)]
    pub accept_plain: bool,
    /// For FTPS: whether the certificate trusted for the connection stays when it is changed; ignored for a new connection.
    /// A change of protocol, host, port or user removes it whatever this says. The page cannot give a certificate.
    #[serde(default)]
    pub keep_certificate: bool,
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
/// as given, `null` too, the user, and the protocol unless it is SFTP: what an SFTP connection hashed before protocols were
/// saved is unchanged, so the passwords saved for it are still found). A record whose protocol, host, port or user were
/// changed (in its file, by hand) has another binding and so finds no password: the one saved for the old server is never
/// given to the new one. The id, the name, the key file, the folder, the certificate, the acceptance of plain FTP and
/// `has_password` are not part of it. The hash is not secret; it only tells servers apart.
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

    // After the last field, which ends where it says it does, so that nothing of it can be moved into the tag.
    match site.protocol {
        RemoteProtocol::Sftp => {}
        RemoteProtocol::Ftps => {
            bound(hasher.update(&[2]), b"ftps");
        }
        RemoteProtocol::Ftp => {
            bound(hasher.update(&[2]), b"ftp");
        }
    }

    hasher.finalize().to_hex()[..32].to_owned()
}

/// A field of the binding, with its length first so that where one ends and the next begins cannot be moved.
fn bound<'a>(hasher: &'a mut blake3::Hasher, field: &[u8]) -> &'a mut blake3::Hasher {
    hasher.update(&(field.len() as u64).to_be_bytes()).update(field)
}

#[cfg(test)]
mod tests;
