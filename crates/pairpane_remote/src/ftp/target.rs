//! What an FTP or FTPS connection is made to: the checks of what the Connect dialog collected, and the label the path bar
//! shows. Nothing is resolved here (no `ssh_config` is involved): the host is connected to as typed.

use std::io;

use pairpane_core::model::{ConnectTarget, RemoteProtocol};
use rustls::pki_types::ServerName;

use super::FTP_PORT;
use crate::error::fail;
use crate::plan::check_host;

/// The longest user name taken, in bytes.
const MAX_USER: usize = 255;

/// The user names that mean "anyone": the password is an address by custom, and nothing is asked.
const ANONYMOUS: [&str; 2] = ["anonymous", "ftp"];

/// A connection to make, checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FtpTarget {
    /// [`RemoteProtocol::Ftps`] or [`RemoteProtocol::Ftp`].
    pub(crate) protocol: RemoteProtocol,
    /// The host as typed (trimmed): a name or an address, which the certificate of an FTPS server is checked against.
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) user: String,
}

impl FtpTarget {
    /// What the path bar calls the server: `ftps://user@host` (`ftp://` for plain FTP), with the port when it is not 21.
    pub(crate) fn label(&self) -> String {
        let scheme = match self.protocol {
            RemoteProtocol::Ftps => "ftps",
            _ => "ftp",
        };
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };

        if self.port == FTP_PORT {
            format!("{scheme}://{}@{host}", self.user)
        } else {
            format!("{scheme}://{}@{host}:{}", self.user, self.port)
        }
    }

    /// The user is one that gets in without a password of its own.
    pub(crate) fn anonymous(&self) -> bool {
        ANONYMOUS.iter().any(|name| self.user.eq_ignore_ascii_case(name))
    }
}

fn invalid(message: &'static str) -> io::Error {
    fail(io::ErrorKind::InvalidInput, message)
}

/// Checks `input` (an FTPS or FTP target) and fills in the port. `InvalidInput` for a host that is not valid (for FTPS
/// also one that cannot be a certificate's name, such as an address with a zone), the port 0, a missing or unusable user
/// name (FTP has no default user, and `@` is allowed in one), or a key file (it is for SFTP).
pub(crate) fn check(input: &ConnectTarget) -> io::Result<FtpTarget> {
    if input.protocol == RemoteProtocol::Sftp {
        return Err(invalid("the protocol is not FTP"));
    }

    let host = input.host.trim();

    check_host(host)?;

    if input.port == Some(0) {
        return Err(invalid("the port is not valid"));
    }

    if input.key_file.as_deref().is_some_and(|path| !path.trim().is_empty()) {
        return Err(invalid("a key file is used with SFTP only"));
    }

    let user = input
        .user
        .as_deref()
        .map(str::trim)
        .filter(|user| !user.is_empty())
        .ok_or_else(|| invalid("there is no user name"))?;

    if user.len() > MAX_USER || user.chars().any(char::is_control) {
        return Err(invalid("the user name is not valid"));
    }

    if input.protocol == RemoteProtocol::Ftps && ServerName::try_from(host.to_owned()).is_err() {
        return Err(invalid("the host name cannot be used with FTPS"));
    }

    Ok(FtpTarget {
        protocol: input.protocol,
        host: host.to_owned(),
        port: input.port.unwrap_or(FTP_PORT),
        user: user.to_owned(),
    })
}
