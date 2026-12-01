//! What a saved connection may hold: [`site_from`] turns what the Connect dialog sent into a record, or says why not.

use std::io;

use pairpane_core::model::{ConnectTarget, RemoteProtocol, SavedSite, SavedSiteInput};
use pairpane_core::vfs::RemotePath;

use crate::error::fail;
use crate::ftp;
use crate::pin::CertPin;
use crate::plan::{check_host, valid_user};
use crate::saved::MAX_SAVED_NAME_CHARS;

/// The longest key file path and start folder kept, in bytes.
const MAX_PATH_BYTES: usize = 1024;

/// What a name may not hold besides control characters: invisible and direction-changing characters, which could make two
/// names look the same or hide what a name says. The same set as the page writes out in a name (`MISLEADING` in
/// `panes/format.ts`): the soft hyphen, the Arabic letter mark, the Mongolian vowel separator, the zero-width and
/// direction marks, the line and paragraph separators, the word joiner and invisible operators, the isolates and
/// deprecated format characters, the byte order mark and the tag characters.
const HIDDEN: [(char, char); 9] = [
    ('\u{00AD}', '\u{00AD}'),
    ('\u{061C}', '\u{061C}'),
    ('\u{180E}', '\u{180E}'),
    ('\u{200B}', '\u{200F}'),
    ('\u{2028}', '\u{202E}'),
    ('\u{2060}', '\u{2064}'),
    ('\u{2066}', '\u{206F}'),
    ('\u{FEFF}', '\u{FEFF}'),
    ('\u{E0000}', '\u{E007F}'),
];

pub(crate) fn invalid(message: &'static str) -> io::Error {
    fail(io::ErrorKind::InvalidInput, message)
}

/// The text that says a saved connection is not there, or the id is not one.
pub(crate) fn not_known() -> io::Error {
    fail(io::ErrorKind::NotFound, "This saved connection is not known.")
}

/// An id made by [`new_site_id`]: 32 lowercase hexadecimal digits.
pub fn valid_site_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// A new id, from 128 random bits. It is not looked for among the saved ones: the caller does that.
pub fn new_site_id() -> io::Result<String> {
    random_hex(16)
}

/// `bytes` random bytes as lowercase hexadecimal.
pub(crate) fn random_hex(bytes: usize) -> io::Result<String> {
    let mut bits = vec![0u8; bytes];

    getrandom::fill(&mut bits).map_err(|_| fail(io::ErrorKind::Other, "no random numbers are available"))?;

    Ok(bits.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Whether two connections lead to the same server for the same user: the protocol, the host (ASCII case ignored), the port
/// and the user. A password saved for one is not for the other, and neither is the certificate trusted for one.
pub fn same_server(a: &SavedSite, b: &SavedSite) -> bool {
    a.protocol == b.protocol && a.host.eq_ignore_ascii_case(&b.host) && a.port == b.port && a.user == b.user
}

/// The record `input` stands for, as it is kept: every text trimmed, an empty user, key file or folder as `None`. Every
/// refusal is an `InvalidInput` with a fixed text for the user. The `id` is the one the record keeps (see
/// [`new_site_id`]), `has_password` whether the keychain holds a password for it.
///
/// An FTPS or FTP connection needs a user (one that may hold an `@`), has no key file, and its host must be one FTP can use.
/// `plain_accepted` is the input's `accept_plain` for FTP and `false` for the others. The record has no certificate: that is
/// the app's to give, never the page's.
pub fn site_from(input: SavedSiteInput, id: String, has_password: bool) -> io::Result<SavedSite> {
    if !valid_site_id(&id) {
        return Err(invalid("This saved connection is not known."));
    }

    let name = input.name.trim();

    if name.is_empty() {
        return Err(invalid("Enter a name for the connection."));
    }

    if name.chars().count() > MAX_SAVED_NAME_CHARS {
        return Err(invalid("The name is longer than 100 characters."));
    }

    if name.chars().any(|c| c.is_control() || hidden(c)) {
        return Err(invalid("The name has characters that cannot be shown."));
    }

    let host = input.host.trim();

    check_host(host)?;

    if input.port == Some(0) {
        return Err(invalid("the port is not valid"));
    }

    let user = non_empty(input.user.as_deref());
    let key_file = non_empty(input.key_file.as_deref());

    if input.protocol == RemoteProtocol::Sftp {
        if user.is_some_and(|user| !valid_user(user)) {
            return Err(invalid("the user name is not valid"));
        }

        if key_file.is_some_and(|path| path.len() > MAX_PATH_BYTES || path.chars().any(char::is_control)) {
            return Err(invalid("The key file path is not valid."));
        }
    } else {
        ftp::check(&ConnectTarget {
            host: host.to_owned(),
            port: input.port,
            user: user.map(str::to_owned),
            key_file: key_file.map(str::to_owned),
            protocol: input.protocol,
        })?;
    }

    let path = non_empty(input.path.as_deref());

    if path.is_some_and(|path| path.len() > MAX_PATH_BYTES || RemotePath::new(path).is_err()) {
        return Err(invalid("The start folder must be an absolute path on the server."));
    }

    Ok(SavedSite {
        id,
        name: name.to_owned(),
        host: host.to_owned(),
        port: input.port,
        user: user.map(str::to_owned),
        key_file: key_file.map(str::to_owned),
        path: path.map(str::to_owned),
        has_password,
        protocol: input.protocol,
        certificate: None,
        plain_accepted: input.protocol == RemoteProtocol::Ftp && input.accept_plain,
    })
}

/// Whether `site` is what [`site_from`] would make of it: a record that the app made, not an edited or foreign one. Its
/// certificate (which [`site_from`] never gives) must be one a pin can be made of and be of an FTPS connection, and an FTP
/// connection has no password. Otherwise `InvalidInput`, with the reason when [`site_from`] gives one.
pub(crate) fn check_normal(site: &SavedSite) -> io::Result<()> {
    let input = SavedSiteInput {
        id: Some(site.id.clone()),
        name: site.name.clone(),
        host: site.host.clone(),
        port: site.port,
        user: site.user.clone(),
        key_file: site.key_file.clone(),
        path: site.path.clone(),
        keep_password: site.has_password,
        protocol: site.protocol,
        accept_plain: site.plain_accepted,
        keep_certificate: false,
    };
    let mut made = site_from(input, site.id.clone(), site.has_password)?;

    // The certificate is the one thing the app keeps that the input cannot say.
    made.certificate.clone_from(&site.certificate);

    let pin_ok = site
        .certificate
        .as_deref()
        .is_none_or(|text| site.protocol == RemoteProtocol::Ftps && CertPin::parse(text).is_some());
    let password_ok = site.protocol != RemoteProtocol::Ftp || !site.has_password;

    if made == *site && pin_ok && password_ok {
        Ok(())
    } else {
        Err(invalid("The saved connection is not valid."))
    }
}

/// The names of two connections are the same when only their case differs.
pub(crate) fn same_name(a: &SavedSite, b: &SavedSite) -> bool {
    a.name.to_lowercase() == b.name.to_lowercase()
}

fn hidden(c: char) -> bool {
    HIDDEN.iter().any(|&(first, last)| (first..=last).contains(&c))
}

fn non_empty(text: Option<&str>) -> Option<&str> {
    text.map(str::trim).filter(|text| !text.is_empty())
}
