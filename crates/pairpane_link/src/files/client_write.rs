//! The calls of a [`DeviceFs`] that go beyond reading: resolving a path, the changes that answer `done`, and the upload that
//! keeps its stream open for the bytes of a file.
//!
//! A change is made once (see [`Inner::once`](super::client::Inner)). A device that answers one `unsupported` is an older
//! Pairpane that does not know it, which is told as [`needs_update_to_change`] and noted by the caller, so the next job is
//! refused before it starts.

use std::io;

use iroh::endpoint::{Connection, SendStream};
use pairpane_core::vfs::{RemotePath, RemoteWriter};

use super::client::{Active, Limits, ask, next, open_request};
use super::client_fs::DeviceFs;
use super::error::{needs_update_to_change, unexpected};
use super::frame::{MAX_CONTROL, STREAM_ABORT};
use super::proto::{Message, Request};
use super::writer::DeviceWriter;

/// What a call is told when the device answered it `unsupported`: its Pairpane is older, and does not know it.
fn of_old(error: io::Error) -> io::Error {
    if error.kind() == io::ErrorKind::Unsupported {
        needs_update_to_change()
    } else {
        error
    }
}

/// The path the device says `path` is, with no link on it.
async fn realpath(conn: Connection, path: String, limits: Limits) -> io::Result<RemotePath> {
    let mut recv = ask(&conn, &Request::Realpath { path }, limits).await?;

    match next(&mut recv, MAX_CONTROL, limits.header).await.map_err(of_old)? {
        super::client::Got::Message(Message::Path(text)) => RemotePath::new(&text).map_err(|_| unexpected()),
        _ => Err(unexpected()),
    }
}

/// A change the device answers with `done`.
async fn change(conn: Connection, request: Request, limits: Limits) -> io::Result<()> {
    let mut recv = ask(&conn, &request, limits).await?;

    match next(&mut recv, MAX_CONTROL, limits.header).await.map_err(of_old)? {
        super::client::Got::Message(Message::Done {}) => Ok(()),
        _ => Err(unexpected()),
    }
}

/// Opens an upload: the halves of its stream, once the device says it made the file and takes the bytes. The stream is reset
/// when it does not.
async fn open_upload(
    conn: Connection,
    path: String,
    limits: Limits,
) -> io::Result<(SendStream, iroh::endpoint::RecvStream)> {
    let (mut send, mut recv) = open_request(&conn, &Request::Create { path }, limits).await?;

    let answer = match next(&mut recv, MAX_CONTROL, limits.header).await.map_err(of_old) {
        Ok(super::client::Got::Message(Message::Created {})) => Ok(()),
        Ok(_) => Err(unexpected()),
        Err(error) => Err(error),
    };
    if let Err(error) = answer {
        let _ = send.reset(STREAM_ABORT);

        return Err(error);
    }

    Ok((send, recv))
}

impl DeviceFs {
    /// `path` as the device spells it with every link resolved, which it answers for a path that has none (`NotFound` when it
    /// is not there, `InvalidInput` when a link is on it). May be repeated on a new connection, as a read. A device that
    /// answers it is a Pairpane that knows the changes, so a device that was noted as an older one (and has been updated
    /// since) is not any more.
    pub(super) fn real_path(&self, path: &RemotePath) -> io::Result<RemotePath> {
        let path = path.as_str().to_owned();
        let result = self.run(None, move |conn, limits| realpath(conn, path.clone(), limits));

        if result.is_ok() {
            self.0.old.store(false, std::sync::atomic::Ordering::Release);
        }

        self.noted(result)
    }

    /// Makes a change that the device answers with `done`.
    pub(super) fn change(&self, request: Request) -> io::Result<()> {
        self.run_once(None, move |conn, limits| change(conn, request, limits))
    }

    /// Renames the item `from` to the name `to` has: a device renames in the folder an item is in, and not further.
    pub(super) fn rename_in_folder(&self, from: &RemotePath, to: &RemotePath) -> io::Result<()> {
        let (Some(folder), Some(name)) = (to.parent(), to.components().last()) else {
            return Err(super::error::fail(
                io::ErrorKind::InvalidInput,
                "the device renames only within a folder",
            ));
        };
        if from.parent().as_ref() != Some(&folder) {
            return Err(super::error::fail(
                io::ErrorKind::InvalidInput,
                "the device renames only within a folder",
            ));
        }

        self.change(Request::Rename {
            path: from.as_str().to_owned(),
            to: name.to_owned(),
        })
    }

    /// Makes the new file `path` on the device, and writes what it is given to it.
    pub(super) fn upload(&self, path: &RemotePath) -> io::Result<Box<dyn RemoteWriter>> {
        let path = path.as_str().to_owned();
        let active = Active::new(&self.0);

        let streams = self.run_once(None, move |conn, limits| open_upload(conn, path, limits))?;

        Ok(Box::new(DeviceWriter::start(
            &self.0.handle,
            streams,
            self.0.limits(),
            active,
        )))
    }
}
