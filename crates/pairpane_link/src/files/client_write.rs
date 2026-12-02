//! The calls of a [`DeviceFs`] that go beyond reading: resolving a path, the changes that answer `done`, and the upload that
//! keeps its stream open for the bytes of a file.
//!
//! A change is made once (see [`Inner::once`](super::client::Inner)). A device that answers one `unsupported` is an older
//! Pairpane that does not know it, which is told as [`needs_update_to_change`] and noted by the caller, so the next job is
//! refused before it starts.
//!
//! An upload is asked as `upload`, which the device may take up again after a lost connection (see
//! [`writer_resume`](super::writer_resume)). A device that has `create` and not `upload` answers `unsupported`; the file is
//! then asked as `create` on the same connection, and the rest of the session asks for `create` at once.

use std::io;

use std::sync::Arc;
use std::sync::atomic::Ordering;

use iroh::endpoint::{Connection, RecvStream, SendStream};
use pairpane_core::vfs::{RemotePath, RemoteWriter};

use super::client::{Active, Got, Limits, ask, next, open_request};
use super::client_fs::DeviceFs;
use super::error::{needs_update_to_change, unexpected};
use super::frame::{MAX_CONTROL, STREAM_ABORT, STREAM_PARK};
use super::proto::{Message, Request};
use super::token::Token;
use super::writer::DeviceWriter;
use super::writer_pump::Resume;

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

/// Sends `request` on a new stream and reads the first answer to it. The stream is reset when the answer is an error.
pub(super) async fn begin(
    conn: &Connection,
    request: Request,
    limits: Limits,
) -> io::Result<(SendStream, RecvStream, Message)> {
    // A request to take an upload up again that is given up leaves the file kept, as it was: the device has taken it
    // out of its table by then, and puts it back when the stream is reset so.
    let abort = if matches!(request, Request::Resume { .. }) {
        STREAM_PARK
    } else {
        STREAM_ABORT
    };
    let (mut send, mut recv) = open_request(conn, &request, limits).await?;

    match next(&mut recv, MAX_CONTROL, limits.header).await {
        Ok(Got::Message(message)) => Ok((send, recv, message)),
        Ok(Got::Data(_)) => {
            let _ = send.reset(abort);

            Err(unexpected())
        }
        Err(error) => {
            let _ = send.reset(abort);

            Err(error)
        }
    }
}

/// An upload that is open: the halves of its stream, and the token it can be taken up again by (an upload made with `create`
/// has none).
struct Opened {
    send: SendStream,
    recv: RecvStream,
    conn: Connection,
    token: Option<Token>,
    /// The device did not take `upload`, and `create` was asked in its place.
    fell_back: bool,
}

/// Opens an upload: asks for `upload` unless the device is known not to take it, and for `create` when it says `unsupported`.
/// The stream is reset when the device does not make the file.
async fn open_upload(conn: Connection, path: String, plain: bool, limits: Limits) -> io::Result<Opened> {
    if !plain {
        match begin(&conn, Request::Upload { path: path.clone() }, limits).await {
            Ok((send, recv, Message::Uploading { token })) => {
                return Ok(Opened {
                    send,
                    recv,
                    conn,
                    token: Some(token),
                    fell_back: false,
                });
            }
            Ok((mut send, ..)) => {
                let _ = send.reset(STREAM_ABORT);

                return Err(unexpected());
            }
            // A Pairpane that has `create` and nothing newer; one that has neither says so to `create` as well.
            Err(error) if error.kind() == io::ErrorKind::Unsupported => {}
            Err(error) => return Err(error),
        }
    }

    match begin(&conn, Request::Create { path }, limits).await.map_err(of_old)? {
        (send, recv, Message::Created {}) => Ok(Opened {
            send,
            recv,
            conn,
            token: None,
            fell_back: !plain,
        }),
        (mut send, ..) => {
            let _ = send.reset(STREAM_ABORT);

            Err(unexpected())
        }
    }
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

        let (asked, plain) = (path.clone(), self.0.no_upload.load(Ordering::Acquire));
        let opened = self.run_once(None, move |conn, limits| open_upload(conn, asked, plain, limits))?;

        if opened.fell_back {
            self.0.no_upload.store(true, Ordering::Release);
        }
        let resume = opened.token.map(|token| Resume {
            inner: Arc::clone(&self.0),
            path,
            token,
            conn: opened.conn,
        });

        Ok(Box::new(DeviceWriter::start(
            &self.0.handle,
            (opened.send, opened.recv),
            resume,
            (self.0.limits(), active),
        )))
    }
}
