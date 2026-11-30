//! The calls of [`SftpFs`] that change a server and that an upload makes: a new file, a rename that does not replace, a
//! folder, a folder's mode and time, the mode of a file, and the removal of a file nobody waits for. Each runs once on the
//! site's connection ([`SftpFs::run_once`]): after a lost connection nobody can tell whether it took effect, so none is
//! repeated.
//!
//! SFTP version 3 has no status for "it exists already": OpenSSH answers a make that met something with the general
//! failure. So a general failure of a make, or of a rename, is followed by a look at the name on the same connection, and
//! something there is the answer `AlreadyExists`.

use std::io;
use std::sync::Arc;

use pairpane_core::vfs::{RemotePath, RemoteWriter};
use russh_sftp::client::RawSftpSession;
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::protocol::{FileAttributes, OpenFlags, Packet, SetStat, StatusCode};
use russh_sftp::ser;

use crate::error::{already_exists, fail, from_sftp};
use crate::link::{LSETSTAT, Link};
use crate::runtime::limited;
use crate::sftp::SftpFs;
use crate::sftp_write::SftpWriter;

/// The permission bits a call may set (the file type and the special bits are the server's).
const MODE_BITS: u32 = 0o777;

/// Attributes that carry only a mode.
fn with_mode(mode: u32) -> FileAttributes {
    FileAttributes {
        permissions: Some(mode & MODE_BITS),
        ..FileAttributes::default()
    }
}

impl SftpFs {
    /// `OPEN` with `WRITE | CREATE | EXCL`: the server makes the file only if nothing is there (not even a link that
    /// points nowhere), and the file has `mode` from the start.
    pub(crate) fn create_file(&self, path: &RemotePath, mode: u32) -> io::Result<Box<dyn RemoteWriter>> {
        // Taken first, as for a reader: the connection is not closed for being idle while the file is open.
        let lease = self.site.lease_owned();
        let (link, handle) = self.run_once(|link| {
            let name = path.as_str().to_owned();
            let attrs = with_mode(mode);
            let flags = OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE;
            let opened = self
                .request(link, move |sftp| async move { sftp.open(name, flags, attrs).await })
                .map_err(|error| self.something_there(link, path, error))?;

            Ok((Arc::clone(link), opened.handle))
        })?;

        Ok(Box::new(SftpWriter::start(
            link,
            Arc::clone(&self.site),
            handle,
            path.as_str().to_owned(),
            lease,
        )))
    }

    /// `SSH_FXP_RENAME`, never the `posix-rename` extension: a server that follows the protocol's third version does not
    /// replace the target. (One that does is the residual in [`RemoteFs`](pairpane_core::vfs::RemoteFs).)
    pub(crate) fn rename_without_replacing(&self, from: &RemotePath, to: &RemotePath) -> io::Result<()> {
        self.run_once(|link| {
            let (old, new) = (from.as_str().to_owned(), to.as_str().to_owned());

            self.request(link, move |sftp| async move { sftp.rename(old, new).await })
                .map(|_| ())
                .map_err(|error| self.something_there(link, to, error))
        })
    }

    pub(crate) fn make_folder(&self, path: &RemotePath, mode: u32) -> io::Result<()> {
        self.run_once(|link| {
            let name = path.as_str().to_owned();
            let attrs = with_mode(mode);

            self.request(link, move |sftp| async move { sftp.mkdir(name, attrs).await })
                .map(|_| ())
                .map_err(|error| self.something_there(link, path, error))
        })
    }

    /// The mode and time of a folder: by `lsetstat@openssh.com` where the server has it, which does not follow a link in
    /// the folder's place; otherwise by `SSH_FXP_SETSTAT`, which does (the residual in
    /// [`RemoteFs`](pairpane_core::vfs::RemoteFs)).
    pub(crate) fn set_meta(&self, path: &RemotePath, mode: u32, modified_s: Option<u32>) -> io::Result<()> {
        self.run_once(|link| {
            let name = path.as_str().to_owned();
            let attrs = FileAttributes {
                atime: modified_s,
                mtime: modified_s,
                ..with_mode(mode)
            };

            if link.extensions.lsetstat {
                self.request(link, move |sftp| async move { lsetstat(&sftp, name, attrs).await })
            } else {
                self.request(
                    link,
                    move |sftp| async move { sftp.setstat(name, attrs).await.map(|_| ()) },
                )
            }
        })
    }

    /// Removes `path` in the background, on the connection it is called on: the call ends once the request is on its way,
    /// and the connection is kept from closing for being idle until the server has answered or the request limit ran out.
    pub(crate) fn discard(&self, path: &RemotePath) -> io::Result<()> {
        let lease = self.site.lease_owned();
        let limit = self.site.config.timeouts.request;

        self.run_once(|link| {
            let link = Arc::clone(link);
            let name = path.as_str().to_owned();

            self.site.runtime.spawn(async move {
                let _ = limited(limit, async { link.sftp.remove(name).await.map_err(from_sftp) }).await;

                drop(lease);
            });

            Ok(())
        })
    }

    /// `error` of a call that made `path` (or moved to it), as the caller wants it: a general failure with something at
    /// `path` is `AlreadyExists`. The look is made on `link`, whose answer is not repeated or trusted beyond that.
    fn something_there(&self, link: &Link, path: &RemotePath, error: io::Error) -> io::Error {
        if error.kind() != io::ErrorKind::Other {
            return error;
        }

        let name = path.as_str().to_owned();
        let looked = self.request(link, move |sftp| async move { sftp.lstat(name).await });

        if looked.is_ok() { already_exists() } else { error }
    }
}

/// The request `lsetstat@openssh.com`: the path and the attributes, as a `SETSTAT` has them after its id.
fn lsetstat_payload(path: String, attrs: FileAttributes) -> io::Result<Vec<u8>> {
    let request = SetStat { id: 0, path, attrs };
    let bytes = ser::to_bytes(&request).map_err(|_| fail(io::ErrorKind::Other, "the request could not be made"))?;

    Ok(bytes[ID_BYTES..].to_vec())
}

/// The length of the request id that starts a `SETSTAT`.
const ID_BYTES: usize = 4;

async fn lsetstat(sftp: &RawSftpSession, path: String, attrs: FileAttributes) -> Result<(), SftpError> {
    let payload = lsetstat_payload(path, attrs).map_err(|_| SftpError::UnexpectedPacket)?;

    match sftp.extended(LSETSTAT, payload).await? {
        Packet::Status(status) if status.status_code == StatusCode::Ok => Ok(()),
        Packet::Status(status) => Err(status.into()),
        _ => Err(SftpError::UnexpectedPacket),
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn lsetstat_carries_the_path_and_the_attributes_of_a_setstat_without_its_id() {
        let attrs = FileAttributes {
            permissions: Some(0o755),
            atime: Some(1_700_000_000),
            mtime: Some(1_700_000_000),
            ..FileAttributes::default()
        };
        let payload = lsetstat_payload("/a/b".to_owned(), attrs).expect("encoded");
        let mut expected = Vec::new();

        // string path
        expected.extend_from_slice(&4u32.to_be_bytes());
        expected.extend_from_slice(b"/a/b");
        // ATTRS: the flags (PERMISSIONS | ACMODTIME), the permissions, the access time and the modification time
        expected.extend_from_slice(&0x0000_000cu32.to_be_bytes());
        expected.extend_from_slice(&0o755u32.to_be_bytes());
        expected.extend_from_slice(&1_700_000_000u32.to_be_bytes());
        expected.extend_from_slice(&1_700_000_000u32.to_be_bytes());

        assert_eq!(payload, expected);
    }

    #[test]
    fn a_mode_alone_sets_no_time() {
        let payload = lsetstat_payload("/d".to_owned(), with_mode(0o2755)).expect("encoded");

        assert_eq!(
            payload[6..10],
            0x0000_0004u32.to_be_bytes(),
            "only the permissions flag"
        );
        assert_eq!(payload[10..], 0o755u32.to_be_bytes(), "the special bits are not sent");
    }
}
