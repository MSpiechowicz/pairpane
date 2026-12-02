//! The side that asks: a paired device's folders as a [`RemoteFs`], so a pane browses them, a copy reads from them and an
//! upload, a rename or a deletion works on them like on any other remote site.
//!
//! One connection is made when the first call needs it and kept; it is made again after it is lost or closed. A call
//! that fails because the connection was lost is made once more on a new one (`read_dir`, `stat`, `lstat`, `realpath` and
//! the open of a file); a read that is under way is never repeated, and neither is a call that changes something (`remove`,
//! `rmdir`, `rename`, `mkdir`, the permissions of a folder, the making of a file): after a lost connection it is not known
//! whether it took effect, and the caller is told so. The one exception is an upload that the device can take up again, which
//! asks for the file it made by its token (see [`writer_resume`](super::writer_resume)). A device whose Pairpane does not know these calls answers `unsupported`,
//! which is taken as an older Pairpane (see `error::needs_update_to_change`). Every wait has a limit ([`Limits`]), and a call that is given a
//! cancel flag ends with `Interrupted` within 50 ms of it being set. The errors are fixed texts: what the other device
//! says is told by its kind only, and never shown.
//!
//! The calls block, so they are made from plain threads (see [`bridge`](super::bridge)).

use std::io;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use iroh::EndpointId;
use iroh::endpoint::{ApplicationClose, Connection, ConnectionError, RecvStream, SendStream};
use pairpane_core::model::SiteId;
use pairpane_core::vfs::{RemoteFs, RemotePath};
use tokio::runtime::Handle;
use tokio::sync::Mutex as AsyncMutex;
use tokio::time::timeout;

use super::FILES_ALPN;
use super::client_fs::DeviceFs;

use super::error::{busy, closed, needs_update, not_paired, timed_out, unexpected, unreachable};
use super::frame::{self, Frame, MAX_REQUEST};
use super::proto::{Message, Request};

use super::taken::Caps;
use crate::link::ctx::{Ctx, lock};
use crate::link::hello::{self, Probe};
use crate::wire::{CLOSE_BUSY, CLOSE_DONE, CLOSE_NOT_ALLOWED};

/// How long each wait is, and how much of a listing is taken.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    /// Setting up a connection.
    pub(crate) connect: Duration,
    /// The first frame of an answer.
    pub(crate) header: Duration,
    /// Between two frames of an answer (the pages of a listing, the frames of a file), and the wait of a write for the other
    /// side to take what was sent.
    pub(crate) stall: Duration,
    /// The end of an upload: the device checks the bytes and flushes the file to its disk, and answers after that. Longer than
    /// the 120 seconds the device itself waits for the file.
    pub(crate) finish: Duration,
    /// How long an upload that can be taken up again tries to make a connection after one is lost (the device keeps the file
    /// for a minute).
    pub(crate) reconnect: Duration,
    /// How long it waits between two tries.
    pub(crate) retry: Duration,
    /// The most a listing is taken.
    pub(crate) caps: Caps,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(10),
            header: Duration::from_secs(15),
            stall: Duration::from_secs(30),
            finish: Duration::from_secs(135),
            reconnect: Duration::from_secs(30),
            retry: Duration::from_secs(1),
            caps: Caps::default(),
        }
    }
}

/// What a frame of an answer was.
pub(super) enum Got {
    Message(Message),
    Data(Vec<u8>),
}

/// The next frame of an answer within `within`. An answer of the device that is an error is the error, in the words of
/// this crate; an answer that ends, or cannot be read, is an error too.
pub(super) async fn next(recv: &mut RecvStream, json_limit: usize, within: Duration) -> io::Result<Got> {
    let frame = timeout(within, frame::read_frame(recv, json_limit))
        .await
        .map_err(|_| timed_out())??;

    match frame {
        None => Err(super::error::fail(
            io::ErrorKind::UnexpectedEof,
            "the answer ended early",
        )),
        Some(Frame::Data(bytes)) => Ok(Got::Data(bytes)),
        Some(Frame::Json(bytes)) => match serde_json::from_slice::<Message>(&bytes) {
            Ok(Message::Error(kind)) => Err(kind.to_io()),
            Ok(message) => Ok(Got::Message(message)),
            Err(_) => Err(unexpected()),
        },
    }
}

/// What a call that is under way counts for: a site is idle only when none is.
pub(super) struct Active(Arc<Inner>);

impl Active {
    pub(super) fn new(inner: &Arc<Inner>) -> Self {
        inner.active.fetch_add(1, Ordering::AcqRel);

        Self(Arc::clone(inner))
    }
}

impl Drop for Active {
    fn drop(&mut self) {
        *lock(&self.0.last_used) = Instant::now();
        self.0.active.fetch_sub(1, Ordering::AcqRel);
    }
}

pub(super) struct Inner {
    ctx: Arc<Ctx>,
    node: EndpointId,
    pub(super) site: SiteId,
    pub(super) label: String,
    pub(super) handle: Handle,
    /// The connection that is kept, if there is one.
    conn: Mutex<Option<Connection>>,
    /// Held while a connection is made, so a burst of calls makes one.
    dialing: AsyncMutex<()>,
    closed: AtomicBool,
    active: AtomicUsize,
    last_used: Mutex<Instant>,
    limits: Mutex<Limits>,
    /// The device answered a call that changes something with `unsupported`: its Pairpane is older and takes no changes.
    pub(super) old: AtomicBool,
    /// The device answered `upload` with `unsupported` and took `create`: its Pairpane cannot take an upload up again, so the
    /// next uploads are `create` at once (and the device is not an older one that takes no changes, which `old` says).
    pub(super) no_upload: AtomicBool,
}

impl Inner {
    pub(super) fn limits(&self) -> Limits {
        *lock(&self.limits)
    }

    /// Whether the device is known to be one that takes no changes (see [`Inner::old`]).
    pub(super) fn is_old(&self) -> bool {
        self.old.load(Ordering::Acquire)
    }

    /// Whether the site was closed.
    pub(super) fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    /// The kept connection if it is still open, else a new one.
    pub(super) async fn connection(&self) -> io::Result<Connection> {
        if self.closed.load(Ordering::Acquire) {
            return Err(closed());
        }
        if let Some(conn) = self.kept() {
            return Ok(conn);
        }

        let _dialing = self.dialing.lock().await;
        if let Some(conn) = self.kept() {
            return Ok(conn);
        }

        let conn = self.connect().await?;
        *lock(&self.conn) = Some(conn.clone());
        // A site that was closed while the connection was made keeps none.
        if self.closed.load(Ordering::Acquire) {
            conn.close(CLOSE_DONE, b"bye");
            return Err(closed());
        }

        Ok(conn)
    }

    fn kept(&self) -> Option<Connection> {
        lock(&self.conn)
            .as_ref()
            .filter(|conn| conn.close_reason().is_none())
            .cloned()
    }

    async fn connect(&self) -> io::Result<Connection> {
        let addr = self.ctx.dial(self.node, &[]);

        match timeout(self.limits().connect, self.ctx.endpoint.connect(addr, FILES_ALPN)).await {
            Ok(Ok(conn)) => Ok(conn),
            Ok(Err(_)) => Err(self.why_not_connected().await),
            Err(_) => Err(timed_out()),
        }
    }

    /// Why the files protocol could not be reached: a device that still answers the hello does not speak it (its Pairpane
    /// is older) or has this one unpaired, and a device that does not is not there.
    async fn why_not_connected(&self) -> io::Error {
        match hello::probe(&self.ctx, self.ctx.dial(self.node, &[])).await {
            Probe::Answered { .. } => needs_update(),
            Probe::Refused => not_paired(),
            Probe::Unreachable => unreachable(),
        }
    }

    /// Runs `attempt` on a connection. What comes back is what it answered, or the connection and the error when the
    /// connection was lost: a device that closed the connection because it does not have this one paired, or has as many
    /// as it allows, is told as that instead, and so is any other error.
    async fn tried<T, F, Fut>(&self, attempt: F) -> io::Result<Result<T, (Connection, io::Error)>>
    where
        F: FnOnce(Connection, Limits) -> Fut,
        Fut: Future<Output = io::Result<T>>,
    {
        let conn = self.connection().await?;
        let error = match attempt(conn.clone(), self.limits()).await {
            Ok(done) => return Ok(Ok(done)),
            Err(error) => error,
        };
        if error.kind() != io::ErrorKind::ConnectionAborted {
            return Err(error);
        }
        if let Some(refused) = self.refusal(&conn) {
            return Err(refused);
        }

        Ok(Err((conn, error)))
    }

    /// What the device said by closing the connection, when it did not take this one: it does not have it paired, or has as
    /// many connections of it as it allows.
    pub(super) fn refusal(&self, conn: &Connection) -> Option<io::Error> {
        if is_closed_with(conn, CLOSE_NOT_ALLOWED) {
            return Some(not_paired());
        }

        is_closed_with(conn, CLOSE_BUSY).then(busy)
    }

    /// Runs `attempt` on the connection, and once more on a new one when the connection was lost. A device that closed the
    /// connection because it does not have this one paired is told as that.
    pub(super) async fn with_retry<T, F, Fut>(&self, mut attempt: F) -> io::Result<T>
    where
        F: Fn(Connection, Limits) -> Fut,
        Fut: Future<Output = io::Result<T>>,
    {
        let mut retried = false;

        loop {
            let (conn, error) = match self.tried(&mut attempt).await? {
                Ok(done) => return Ok(done),
                Err(lost) => lost,
            };
            if retried || self.closed.load(Ordering::Acquire) {
                return Err(error);
            }

            retried = true;
            self.drop_connection(&conn);
        }
    }

    /// Runs `attempt` on the connection, once: a call that changes something is never repeated on a new connection, as it is
    /// not known whether it took effect. A connection that was lost is dropped (the next call makes a new one) and is told
    /// as lost, and a device that closed it as `not paired` or `busy` is told as that.
    pub(super) async fn once<T, F, Fut>(&self, attempt: F) -> io::Result<T>
    where
        F: FnOnce(Connection, Limits) -> Fut,
        Fut: Future<Output = io::Result<T>>,
    {
        let (conn, error) = match self.tried(attempt).await? {
            Ok(done) => return Ok(done),
            Err(lost) => lost,
        };
        self.drop_connection(&conn);

        Err(error)
    }

    pub(super) fn drop_connection(&self, conn: &Connection) {
        let mut kept = lock(&self.conn);
        if kept.as_ref().is_some_and(|kept| kept.stable_id() == conn.stable_id()) {
            *kept = None;
        }
    }
}

/// Whether the device closed the connection with `code`: [`CLOSE_NOT_ALLOWED`] when this one is not paired with it,
/// [`CLOSE_BUSY`] when it has as many connections of this one as it allows.
fn is_closed_with(conn: &Connection, code: iroh::endpoint::VarInt) -> bool {
    matches!(
        conn.close_reason(),
        Some(ConnectionError::ApplicationClosed(ApplicationClose { error_code, .. })) if error_code == code
    )
}

/// Sends `request` on a new stream of the connection and keeps both halves open.
pub(super) async fn open_request(
    conn: &Connection,
    request: &Request,
    limits: Limits,
) -> io::Result<(SendStream, RecvStream)> {
    timeout(limits.header, async {
        let (mut send, recv) = conn.open_bi().await.map_err(|_| super::error::lost())?;
        frame::write_json(&mut send, request, MAX_REQUEST).await?;

        io::Result::Ok((send, recv))
    })
    .await
    .map_err(|_| timed_out())?
}

/// Sends `request` on a new stream of the connection and ends the sending half; the answer is read from the stream.
pub(super) async fn ask(conn: &Connection, request: &Request, limits: Limits) -> io::Result<RecvStream> {
    let (mut send, recv) = open_request(conn, request, limits).await?;

    let _ = send.finish();

    Ok(recv)
}

/// A paired device's folders. Made by [`Link::device_site`](crate::Link::device_site); [`fs`](Self::fs) is what a pane and
/// a copy use.
pub struct DeviceSite {
    inner: Arc<Inner>,
}

impl DeviceSite {
    pub(crate) fn new(ctx: Arc<Ctx>, node: EndpointId, site: SiteId, label: String) -> Arc<Self> {
        Arc::new(Self {
            inner: Arc::new(Inner {
                handle: ctx.runtime.clone(),
                ctx,
                node,
                site,
                label,
                conn: Mutex::new(None),
                dialing: AsyncMutex::new(()),
                closed: AtomicBool::new(false),
                active: AtomicUsize::new(0),
                last_used: Mutex::new(Instant::now()),
                limits: Mutex::new(Limits::default()),
                old: AtomicBool::new(false),
                no_upload: AtomicBool::new(false),
            }),
        })
    }

    /// The site as the [`RemoteFs`] the panes and the transfers work through.
    pub fn fs(&self) -> Arc<dyn RemoteFs> {
        Arc::new(DeviceFs(Arc::clone(&self.inner)))
    }

    /// Closes the site: its connection is closed and every later call fails with `NotConnected`. Does not wait.
    pub fn close(&self) {
        self.inner.closed.store(true, Ordering::Release);

        if let Some(conn) = lock(&self.inner.conn).take() {
            conn.close(CLOSE_DONE, b"bye");
        }
    }

    /// Closes the connection when no call has been under way for `idle`; the next call makes a new one. Does not wait.
    pub fn close_if_idle(&self, idle: Duration) {
        let is_idle = self.inner.active.load(Ordering::Acquire) == 0 && lock(&self.inner.last_used).elapsed() >= idle;
        if !is_idle {
            return;
        }

        if let Some(conn) = lock(&self.inner.conn).take() {
            conn.close(CLOSE_DONE, b"idle");
        }
    }

    /// Connects (when not connected yet) and looks at the top of the device's folders: whether the device can be browsed,
    /// and if not, why, in the words of the error. A device that can be browsed is asked one more thing, which only a
    /// Pairpane that takes changes answers: one that does not is then known as that before anything is queued (see
    /// [`RemoteFs::refuses_changes`]). Blocks.
    pub fn check(&self) -> io::Result<()> {
        let fs = DeviceFs(Arc::clone(&self.inner));

        fs.stat(&RemotePath::root())?;
        // Whether the device takes changes is told by the answer of its Pairpane; a failure of the call is not asked about.
        let _ = fs.real_path(&RemotePath::root());

        Ok(())
    }

    /// The limits of the waits, shortened by a test.
    #[cfg(test)]
    pub(crate) fn set_limits(&self, limits: Limits) {
        *lock(&self.inner.limits) = limits;
    }

    /// Closes the connection as one that is lost is closed for the device (with a code that is not "done"), and does not
    /// close the site: a call that goes on makes a new connection.
    #[cfg(test)]
    pub(crate) fn sever(&self) {
        if let Some(conn) = lock(&self.inner.conn).take() {
            conn.close(iroh::endpoint::VarInt::from_u32(77), b"cut");
        }
    }

    /// Which connection is kept, if one is: a call that closed it and made another is told by this changing.
    #[cfg(test)]
    pub(crate) fn connection_id(&self) -> Option<usize> {
        lock(&self.inner.conn).as_ref().map(|conn| conn.stable_id())
    }
}
