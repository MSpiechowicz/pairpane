//! The side that asks: a paired device's folders as a [`RemoteFs`], so a pane browses them and a copy reads from them like
//! any other remote site.
//!
//! One connection is made when the first call needs it and kept; it is made again after it is lost or closed. A call
//! that fails because the connection was lost is made once more on a new one (`read_dir`, `stat`, `lstat` and the open of
//! a file); a read that is under way is never repeated. Every wait has a limit ([`Limits`]), and a call that is given a
//! cancel flag ends with `Interrupted` within 50 ms of it being set. The errors are fixed texts: what the other device
//! says is told by its kind only, and never shown.
//!
//! The calls block, so they are made from plain threads (see [`bridge`](super::bridge)).

use std::io;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use iroh::EndpointId;
use iroh::endpoint::{ApplicationClose, Connection, ConnectionError, RecvStream};
use pairpane_core::model::SiteId;
use pairpane_core::vfs::{RemoteEntry, RemoteFs, RemoteMeta, RemotePath, RemoteReader};
use tokio::runtime::Handle;
use tokio::sync::Mutex as AsyncMutex;
use tokio::time::timeout;

use super::FILES_ALPN;
use super::bridge::call;
use super::error::{busy, closed, needs_update, not_paired, timed_out, unexpected, unreachable};
use super::frame::{self, Frame, MAX_CONTROL, MAX_PAGE, MAX_REQUEST};
use super::proto::{Message, Request, WireMeta};
use super::reader::DeviceReader;
use super::taken::{Caps, Taken};
use crate::link::ctx::{Ctx, lock};
use crate::link::hello::{self, Probe};
use crate::wire::{CLOSE_BUSY, CLOSE_DONE, CLOSE_NOT_ALLOWED};

/// The words of a move that is refused.
const COPY_ONLY: &str = "Files are copied from a paired device, not moved, for now.";

/// The words of a change that is refused.
const NO_CHANGES: &str = "A paired device does not take changes yet.";

/// How long each wait is, and how much of a listing is taken.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    /// Setting up a connection.
    pub(crate) connect: Duration,
    /// The first frame of an answer.
    pub(crate) header: Duration,
    /// Between two frames of an answer (the pages of a listing, the frames of a file).
    pub(crate) stall: Duration,
    /// The most a listing is taken.
    pub(crate) caps: Caps,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(10),
            header: Duration::from_secs(15),
            stall: Duration::from_secs(30),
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
    site: SiteId,
    label: String,
    handle: Handle,
    /// The connection that is kept, if there is one.
    conn: Mutex<Option<Connection>>,
    /// Held while a connection is made, so a burst of calls makes one.
    dialing: AsyncMutex<()>,
    closed: AtomicBool,
    active: AtomicUsize,
    last_used: Mutex<Instant>,
    limits: Mutex<Limits>,
}

impl Inner {
    fn limits(&self) -> Limits {
        *lock(&self.limits)
    }

    /// The kept connection if it is still open, else a new one.
    async fn connection(&self) -> io::Result<Connection> {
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

    /// Runs `attempt` on the connection, and once more on a new one when the connection was lost. A device that closed the
    /// connection because it does not have this one paired is told as that.
    pub(super) async fn with_retry<T, F, Fut>(&self, attempt: F) -> io::Result<T>
    where
        F: Fn(Connection, Limits) -> Fut,
        Fut: Future<Output = io::Result<T>>,
    {
        let mut retried = false;

        loop {
            let conn = self.connection().await?;
            let error = match attempt(conn.clone(), self.limits()).await {
                Ok(done) => return Ok(done),
                Err(error) => error,
            };
            if error.kind() != io::ErrorKind::ConnectionAborted {
                return Err(error);
            }

            if is_closed_with(&conn, CLOSE_NOT_ALLOWED) {
                return Err(not_paired());
            }
            if is_closed_with(&conn, CLOSE_BUSY) {
                return Err(busy());
            }
            if retried || self.closed.load(Ordering::Acquire) {
                return Err(error);
            }

            retried = true;
            self.drop_connection(&conn);
        }
    }

    fn drop_connection(&self, conn: &Connection) {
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

/// Sends `request` on a new stream of the connection and ends the sending half; the answer is read from the stream.
async fn ask(conn: &Connection, request: &Request, limits: Limits) -> io::Result<RecvStream> {
    let (mut send, recv) = timeout(limits.header, async {
        let (mut send, recv) = conn.open_bi().await.map_err(|_| super::error::lost())?;
        frame::write_json(&mut send, request, MAX_REQUEST).await?;

        io::Result::Ok((send, recv))
    })
    .await
    .map_err(|_| timed_out())??;

    let _ = send.finish();

    Ok(recv)
}

/// All the entries of a folder: the pages up to the end.
async fn list(conn: Connection, path: String, limits: Limits) -> io::Result<Vec<RemoteEntry>> {
    let mut recv = ask(&conn, &Request::ReadDir { path }, limits).await?;
    let mut taken = Taken::new(limits.caps);
    let mut within = limits.header;

    loop {
        match next(&mut recv, MAX_PAGE, within).await? {
            Got::Message(Message::Entries(page)) => taken.page(page)?,
            Got::Message(Message::End(None)) => return Ok(taken.into_entries()),
            _ => return Err(unexpected()),
        }

        within = limits.stall;
    }
}

/// The answer to a `stat` or `lstat`.
async fn look(conn: Connection, request: Request, limits: Limits) -> io::Result<Option<RemoteMeta>> {
    let mut recv = ask(&conn, &request, limits).await?;

    match next(&mut recv, MAX_CONTROL, limits.header).await? {
        Got::Message(Message::Meta(meta)) => Ok(meta.map(Into::into)),
        _ => Err(unexpected()),
    }
}

/// Opens a read of the file: the stream to take the bytes from, and what the file was when it was opened.
async fn open(conn: Connection, path: String, limits: Limits) -> io::Result<(RecvStream, WireMeta)> {
    let mut recv = ask(&conn, &Request::Read { path, offset: 0 }, limits).await?;

    match next(&mut recv, MAX_CONTROL, limits.header).await? {
        Got::Message(Message::Opened { meta }) => Ok((recv, meta)),
        _ => Err(unexpected()),
    }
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
    /// and if not, why, in the words of the error. Blocks.
    pub fn check(&self) -> io::Result<()> {
        DeviceFs(Arc::clone(&self.inner)).stat(&RemotePath::root()).map(|_| ())
    }

    /// The limits of the waits, shortened by a test.
    #[cfg(test)]
    pub(crate) fn set_limits(&self, limits: Limits) {
        *lock(&self.inner.limits) = limits;
    }
}

/// The [`RemoteFs`] of a [`DeviceSite`].
struct DeviceFs(Arc<Inner>);

impl DeviceFs {
    /// Runs the attempt on the runtime and waits for it: repeated once on a new connection when the connection was lost.
    fn run<T, F, Fut>(&self, cancel: Option<&AtomicBool>, attempt: F) -> io::Result<T>
    where
        T: Send + 'static,
        F: Fn(Connection, Limits) -> Fut + Send + 'static,
        Fut: Future<Output = io::Result<T>> + Send + 'static,
    {
        let inner = Arc::clone(&self.0);
        let active = Active::new(&inner);

        call(&self.0.handle, cancel, async move {
            let _active = active;

            inner.with_retry(attempt).await
        })
    }
}

impl RemoteFs for DeviceFs {
    fn site(&self) -> SiteId {
        self.0.site
    }

    fn label(&self) -> &str {
        &self.0.label
    }

    fn can_move(&self) -> bool {
        false
    }

    fn move_refusal(&self) -> &'static str {
        COPY_ONLY
    }

    fn refuses_changes(&self) -> Option<&'static str> {
        Some(NO_CHANGES)
    }

    fn read_dir(&self, dir: &RemotePath, cancel: &AtomicBool) -> io::Result<Vec<RemoteEntry>> {
        let path = dir.as_str().to_owned();

        self.run(Some(cancel), move |conn, limits| list(conn, path.clone(), limits))
    }

    fn stat(&self, path: &RemotePath) -> io::Result<Option<RemoteMeta>> {
        let path = path.as_str().to_owned();

        self.run(None, move |conn, limits| {
            look(conn, Request::Stat { path: path.clone() }, limits)
        })
    }

    fn lstat(&self, path: &RemotePath) -> io::Result<Option<RemoteMeta>> {
        let path = path.as_str().to_owned();

        self.run(None, move |conn, limits| {
            look(conn, Request::Lstat { path: path.clone() }, limits)
        })
    }

    /// A link is never followed or read here, so nothing is asked.
    fn read_link(&self, _path: &RemotePath) -> io::Result<String> {
        Err(super::error::fail(
            io::ErrorKind::Unsupported,
            "the device does not tell where a link leads",
        ))
    }

    fn realpath(&self, _path: &RemotePath) -> io::Result<RemotePath> {
        Err(super::error::fail(
            io::ErrorKind::Unsupported,
            "the device does not resolve paths",
        ))
    }

    fn open_read(&self, path: &RemotePath) -> io::Result<Box<dyn RemoteReader>> {
        let path = path.as_str().to_owned();
        let active = Active::new(&self.0);

        let (recv, meta) = self.run(None, move |conn, limits| open(conn, path.clone(), limits))?;
        let stall = self.0.limits().stall;

        Ok(Box::new(DeviceReader::start(
            &self.0.handle,
            recv,
            meta.into(),
            stall,
            active,
        )))
    }
}
