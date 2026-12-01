//! The file of saved connections: its versions, and how a list of records is read from and written to its bytes.

use std::io;

use serde::{Deserialize, Serialize};

use super::SavedSite;
use crate::model::RemoteProtocol;

/// The highest version of the file of saved connections that this version of the app reads and writes. Version 2 has the
/// protocol, the trusted certificate and the acceptance of plain FTP of every record; a list of SFTP connections alone is
/// still written as version 1 (see [`sites_file_bytes`]).
pub const SITES_FILE_VERSION: u64 = 2;

/// The version that only SFTP connections can be written in, and that an older version of the app can read.
const VERSION_1: u64 = 1;

/// Why the bytes of a file of saved connections cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SitesFileError {
    /// Not JSON of the shape this version writes: bad syntax, an unknown field, a wrong type or version 0.
    Damaged,
    /// Written by a newer version of the app (its `version` is higher than [`SITES_FILE_VERSION`]).
    Newer,
}

/// A record of version 1: a [`SavedSite`] before the protocol, the trusted certificate and the acceptance of plain FTP, so
/// an SFTP connection. Kept apart so that a file of SFTP connections stays what an older version wrote and reads.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RecordV1 {
    id: String,
    name: String,
    host: String,
    port: Option<u16>,
    user: Option<String>,
    key_file: Option<String>,
    path: Option<String>,
    has_password: bool,
}

impl From<RecordV1> for SavedSite {
    fn from(record: RecordV1) -> Self {
        Self {
            id: record.id,
            name: record.name,
            host: record.host,
            port: record.port,
            user: record.user,
            key_file: record.key_file,
            path: record.path,
            has_password: record.has_password,
            protocol: RemoteProtocol::Sftp,
            certificate: None,
            plain_accepted: false,
        }
    }
}

impl From<&SavedSite> for RecordV1 {
    fn from(site: &SavedSite) -> Self {
        Self {
            id: site.id.clone(),
            name: site.name.clone(),
            host: site.host.clone(),
            port: site.port,
            user: site.user.clone(),
            key_file: site.key_file.clone(),
            path: site.path.clone(),
            has_password: site.has_password,
        }
    }
}

/// What a file of saved connections is checked against first: its version, whatever else it holds (a newer version may
/// have more).
#[derive(Deserialize)]
struct SitesFileHead {
    version: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SitesFileBody<Record> {
    #[allow(dead_code, reason = "read to be refused when it is wrong; the head has judged it")]
    version: u64,
    sites: Vec<Record>,
}

/// The records of a file of saved connections, as stored (not checked beyond their shape: the caller checks each).
pub fn read_sites_file(bytes: &[u8]) -> Result<Vec<SavedSite>, SitesFileError> {
    let head: SitesFileHead = serde_json::from_slice(bytes).map_err(|_| SitesFileError::Damaged)?;

    match head.version {
        VERSION_1 => {
            let body: SitesFileBody<RecordV1> = serde_json::from_slice(bytes).map_err(|_| SitesFileError::Damaged)?;

            Ok(body.sites.into_iter().map(SavedSite::from).collect())
        }
        SITES_FILE_VERSION => {
            let body: SitesFileBody<SavedSite> = serde_json::from_slice(bytes).map_err(|_| SitesFileError::Damaged)?;

            Ok(body.sites)
        }
        version if version > SITES_FILE_VERSION => Err(SitesFileError::Newer),
        _ => Err(SitesFileError::Damaged),
    }
}

/// Whether the record is an SFTP connection as version 1 holds it.
fn is_version_1(site: &SavedSite) -> bool {
    site.protocol == RemoteProtocol::Sftp && site.certificate.is_none() && !site.plain_accepted
}

/// The text of a file of saved connections: the version and one line per record, so that a record can be removed by hand.
/// Version 1 when every record is an SFTP connection (an older version of the app keeps reading and changing the file),
/// else version 2.
pub fn sites_file_bytes(sites: &[SavedSite]) -> io::Result<Vec<u8>> {
    let text = if sites.iter().all(is_version_1) {
        file_text(VERSION_1, sites.iter().map(RecordV1::from))?
    } else {
        file_text(SITES_FILE_VERSION, sites.iter())?
    };

    Ok(text.into_bytes())
}

fn file_text<Record: Serialize>(version: u64, records: impl ExactSizeIterator<Item = Record>) -> io::Result<String> {
    let empty = records.len() == 0;
    let mut text = format!("{{\"version\":{version},\"sites\":[");

    for (index, record) in records.enumerate() {
        let record = serde_json::to_string(&record).map_err(|_| io::Error::other("the records cannot be written"))?;

        text.push_str(if index == 0 { "\n  " } else { ",\n  " });
        text.push_str(&record);
    }

    text.push_str(if empty { "]}\n" } else { "\n]}\n" });

    Ok(text)
}
