//! The [`RemoteFs`] of a [`DeviceSite`](super::client::DeviceSite): the reads, and the calls that change things, each run on
//! the runtime of the link from a plain thread.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use iroh::endpoint::{Connection, RecvStream};
use pairpane_core::model::SiteId;
use pairpane_core::vfs::{RemoteEntry, RemoteFs, RemoteMeta, RemotePath, RemoteReader, RemoteWriter};

use super::bridge::call;
use super::client::{Active, Got, Inner, Limits, ask, next};
use super::error::{UPDATE_TO_CHANGE, is_old_device, unexpected};
use super::frame::{MAX_CONTROL, MAX_PAGE};
use super::proto::{Message, Request, WireMeta};
use super::reader::DeviceReader;
use super::taken::Taken;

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

/// The [`RemoteFs`] of a [`DeviceSite`].
pub(super) struct DeviceFs(pub(super) Arc<Inner>);

impl DeviceFs {
    /// Notes that the device is an older Pairpane when `result` says so.
    pub(super) fn noted<T>(&self, result: io::Result<T>) -> io::Result<T> {
        if result.as_ref().is_err_and(is_old_device) {
            self.0.old.store(true, Ordering::Release);
        }

        result
    }

    /// Runs the attempt on the runtime and waits for it: once, whatever happens to the connection. For a call that changes
    /// something, which is not repeated on a new connection.
    pub(super) fn run_once<T, F, Fut>(&self, cancel: Option<&AtomicBool>, attempt: F) -> io::Result<T>
    where
        T: Send + 'static,
        F: FnOnce(Connection, Limits) -> Fut + Send + 'static,
        Fut: Future<Output = io::Result<T>> + Send + 'static,
    {
        let inner = Arc::clone(&self.0);
        let active = Active::new(&inner);

        let result = call(&self.0.handle, cancel, async move {
            let _active = active;

            inner.once(attempt).await
        });

        self.noted(result)
    }

    /// Runs the attempt on the runtime and waits for it: repeated once on a new connection when the connection was lost.
    pub(super) fn run<T, F, Fut>(&self, cancel: Option<&AtomicBool>, attempt: F) -> io::Result<T>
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

    /// A move is as exact as a copy, the bytes being checked by hash, unless the device is an older Pairpane.
    fn can_move(&self) -> bool {
        !self.0.is_old()
    }

    fn move_refusal(&self) -> &'static str {
        UPDATE_TO_CHANGE
    }

    fn refuses_changes(&self) -> Option<&'static str> {
        self.0.is_old().then_some(UPDATE_TO_CHANGE)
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

    fn realpath(&self, path: &RemotePath) -> io::Result<RemotePath> {
        self.real_path(path)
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

    fn remove_file(&self, path: &RemotePath) -> io::Result<()> {
        self.change(Request::Remove {
            path: path.as_str().to_owned(),
        })
    }

    fn remove_dir(&self, path: &RemotePath) -> io::Result<()> {
        self.change(Request::Rmdir {
            path: path.as_str().to_owned(),
        })
    }

    /// The file is made private by the device, whatever `mode` is: it has its mode when it is finished.
    fn create_new(&self, path: &RemotePath, _mode: u32) -> io::Result<Box<dyn RemoteWriter>> {
        self.upload(path)
    }

    fn rename(&self, from: &RemotePath, to: &RemotePath) -> io::Result<()> {
        self.rename_in_folder(from, to)
    }

    fn make_dir(&self, path: &RemotePath, mode: u32) -> io::Result<()> {
        self.change(Request::Mkdir {
            path: path.as_str().to_owned(),
            mode,
        })
    }

    fn set_folder_meta(&self, path: &RemotePath, mode: u32, modified_s: Option<u32>) -> io::Result<()> {
        self.change(Request::SetFolderMeta {
            path: path.as_str().to_owned(),
            mode,
            modified: modified_s,
        })
    }
}
