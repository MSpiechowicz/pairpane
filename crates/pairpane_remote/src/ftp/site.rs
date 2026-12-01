//! One FTP or FTPS site: its sign-in and its control connections.
//!
//! FTP carries one transfer at a time on a connection, and a listing or a download holds its connection until it ends. So a
//! site keeps a few connections ([`MAX_CONNECTIONS`]), opened when they are wanted and put away when they are free
//! ([`Leased`] is one in use). A caller that finds them all in use waits for one, up to the request limit.
//!
//! The connections belong to the site, not to the caller: one that dropped is opened again by the next call, without a
//! question (with the password the user gave, which the site keeps, zeroized, for that); one that was idle for a while is
//! closed, and opened again the same way when it is needed. A connection that cannot be opened again is not tried again for
//! [`RETRY_AFTER`]: the callers that come meanwhile get the same failure at once.
//!
//! A connection comes back to the site only when it is whole: not after a timeout or a failure of the socket, not in the
//! middle of a transfer (see [`Leased::spoil`]).

use std::io;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use pairpane_core::archive::Password;
use pairpane_core::model::{ConnectOutcome, SiteId};

use super::conn::{Dial, FtpConn, Opened, Transfer, open};
use super::error::in_step;
use super::look::Lookups;
use super::{Limits, MAX_CONNECTIONS};
use crate::error::{closed, fail};
use crate::site::{Failure, RETRY_AFTER, SiteKey};
use suppaftp::types::FtpResult;

/// A connection that was put away longer ago than this is asked whether it is alive before it is used again.
const PROBE_AFTER: Duration = Duration::from_secs(30);

/// A connection that was put away longer ago than this is closed, however long the idle limit of the pool is: servers close
/// quiet connections after a minute or two, and one kept past that is only found dead.
const IDLE_CLOSE: Duration = Duration::from_secs(90);

/// What a site is made of when it is first connected.
pub(crate) struct Fresh {
    pub(crate) id: SiteId,
    pub(crate) label: String,
    pub(crate) home: String,
    pub(crate) key: SiteKey,
    pub(super) dial: Dial,
    pub(crate) password: Option<Password>,
    /// The connection that signed in.
    pub(super) conn: FtpConn,
}

/// The connections of a site: the ones put away, and how many exist.
struct State {
    idle: Vec<FtpConn>,
    /// The ones put away and the ones in use (and the ones being opened).
    open: usize,
    /// The most there may be: [`MAX_CONNECTIONS`], or fewer for a server that has no room for more.
    limit: usize,
    closed: bool,
}

pub(crate) struct FtpSite {
    pub(crate) id: SiteId,
    pub(crate) label: String,
    /// The folder the server started in.
    pub(crate) home: String,
    pub(crate) key: SiteKey,
    pub(super) limits: Limits,
    /// The listings of folders that the last looks at a path used (see [`Lookups`]).
    pub(super) lookups: Lookups,
    dial: Dial,
    password: Option<Password>,
    state: Mutex<State>,
    /// Signalled when a connection is put away or gone, for the callers that wait for one.
    ready: Condvar,
    /// The last time opening a connection failed, and why.
    failed: Mutex<Option<Failure>>,
}

impl FtpSite {
    pub(crate) fn new(fresh: Fresh) -> Self {
        Self {
            id: fresh.id,
            label: fresh.label,
            home: fresh.home,
            key: fresh.key,
            limits: fresh.dial.limits,
            lookups: Lookups::default(),
            dial: fresh.dial,
            password: fresh.password,
            state: Mutex::new(State {
                idle: vec![fresh.conn],
                open: 1,
                limit: MAX_CONNECTIONS,
                closed: false,
            }),
            ready: Condvar::new(),
            failed: Mutex::new(None),
        }
    }

    pub(crate) fn outcome(&self) -> ConnectOutcome {
        ConnectOutcome::Connected {
            site: self.id,
            label: self.label.clone(),
            home: self.home.clone(),
        }
    }

    /// Forgets that opening a connection failed, so that the next call tries it (the user asked to connect).
    pub(crate) fn forgive(&self) {
        *self.failed() = None;
    }

    pub(super) fn is_closed(&self) -> bool {
        self.state().closed
    }

    /// The limit of a request, which also ends the wait for a free connection.
    pub(super) fn request(&self) -> Duration {
        self.dial.config.timeouts.request
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn failed(&self) -> MutexGuard<'_, Option<Failure>> {
        self.failed.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The failure of an attempt that is too recent to try again, as an error.
    fn recent_failure(&self) -> io::Result<()> {
        match self
            .failed()
            .as_ref()
            .filter(|failure| failure.at.elapsed() < RETRY_AFTER)
        {
            Some(failure) => Err(failure.error()),
            None => Ok(()),
        }
    }

    /// A connection to use: one that is put away (asked whether it is alive first, when it was put away a while ago), or a
    /// new one when the site holds fewer than it may, or the next one that is put away. Blocks. `TimedOut` after the
    /// request limit when they are all in use; `NotConnected` once the site is closed; the failure of opening one.
    pub(super) fn lease(self: &Arc<Self>) -> io::Result<Leased> {
        let deadline = Instant::now() + self.request();
        let mut state = self.state();

        loop {
            if state.closed {
                return Err(closed());
            }

            if let Some(mut conn) = state.idle.pop() {
                drop(state);

                if conn.used.elapsed() < PROBE_AFTER || conn.probe() {
                    return Ok(Leased::new(self, conn));
                }

                state = self.state();
                state.open = state.open.saturating_sub(1);
                self.ready.notify_one();

                continue;
            }

            if state.open < state.limit {
                self.recent_failure()?;
                state.open += 1;
                drop(state);

                match self.reopen() {
                    Ok(conn) => return self.admit(conn),
                    Err(error) => {
                        state = self.state();
                        state.open = state.open.saturating_sub(1);

                        // The server has no room for another connection: keep to the ones there are, and wait for one.
                        if error.kind() == io::ErrorKind::QuotaExceeded && state.open > 0 {
                            state.limit = state.open;

                            continue;
                        }

                        drop(state);
                        self.ready.notify_one();
                        *self.failed() = Some(Failure::of(&error));

                        return Err(error);
                    }
                }
            }

            let left = deadline
                .checked_duration_since(Instant::now())
                .filter(|left| !left.is_zero())
                .ok_or_else(|| fail(io::ErrorKind::TimedOut, "the server is busy"))?;

            state = self
                .ready
                .wait_timeout(state, left)
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .0;
        }
    }

    /// A connection that was opened for a caller; not given out when the site was closed meanwhile.
    fn admit(self: &Arc<Self>, conn: FtpConn) -> io::Result<Leased> {
        *self.failed() = None;

        if self.is_closed() {
            self.give_back(conn, true);

            return Err(closed());
        }

        Ok(Leased::new(self, conn))
    }

    /// A new connection, with the sign-in the user gave: no question is asked, and a server that asks for one now (it
    /// changed, or the password was changed) is refused with `PermissionDenied`.
    fn reopen(&self) -> io::Result<FtpConn> {
        match open(&self.dial, self.password.as_ref())? {
            Opened::Open { conn, .. } => {
                tracing::debug!(site = self.id.0, "a connection to a site was opened");

                Ok(*conn)
            }
            Opened::Password { .. } => Err(fail(
                io::ErrorKind::PermissionDenied,
                "the server no longer accepts the sign-in",
            )),
        }
    }

    /// A connection that is done with: put away when it is whole, closed when it is not (or the site is).
    fn give_back(&self, mut conn: FtpConn, spoiled: bool) {
        let mut state = self.state();
        let gone = if spoiled || state.closed {
            state.open = state.open.saturating_sub(1);

            Some(conn)
        } else {
            conn.used = Instant::now();
            state.idle.push(conn);

            None
        };

        drop(state);
        self.ready.notify_one();
        drop(gone);
    }

    /// Lets go of the connections that are put away: the server has dropped one, so it has probably dropped them all.
    pub(super) fn forget_idle(&self) {
        let gone = {
            let mut state = self.state();
            let gone = std::mem::take(&mut state.idle);

            state.open = state.open.saturating_sub(gone.len());

            gone
        };

        self.ready.notify_all();
        drop(gone);
    }

    /// Closes the connections that have been put away for as long as the pool lets a site be idle (or [`IDLE_CLOSE`]); the
    /// site stays, and opens one again when it is used.
    pub(crate) async fn close_if_idle(&self, idle: Duration) {
        let limit = idle.min(IDLE_CLOSE);
        let stale = {
            let mut state = self.state();
            let (stale, kept): (Vec<FtpConn>, Vec<FtpConn>) = std::mem::take(&mut state.idle)
                .into_iter()
                .partition(|conn| conn.used.elapsed() >= limit);

            state.idle = kept;
            state.open = state.open.saturating_sub(stale.len());

            stale
        };

        if !stale.is_empty() {
            tracing::debug!(site = self.id.0, "idle connections were closed");
        }

        self.ready.notify_all();
        say_goodbye(stale).await;
    }

    /// Closes the site for good; calls that come later fail, and a connection in use is closed when it is given back.
    pub(crate) async fn close(&self) {
        let idle = {
            let mut state = self.state();
            let idle = std::mem::take(&mut state.idle);

            state.closed = true;
            state.open = state.open.saturating_sub(idle.len());

            idle
        };

        self.ready.notify_all();
        say_goodbye(idle).await;
    }
}

/// Says goodbye on each of `conns`, off the runtime's own threads (each waits for the server for a moment).
async fn say_goodbye(conns: Vec<FtpConn>) {
    if conns.is_empty() {
        return;
    }

    let _ = tokio::task::spawn_blocking(move || {
        for conn in conns {
            conn.goodbye();
        }
    })
    .await;
}

/// A connection in use. It goes back to the site when it is dropped, unless it was spoiled.
pub(super) struct Leased {
    site: Arc<FtpSite>,
    conn: Option<FtpConn>,
    spoiled: bool,
}

impl Leased {
    fn new(site: &Arc<FtpSite>, conn: FtpConn) -> Self {
        Self {
            site: Arc::clone(site),
            conn: Some(conn),
            spoiled: false,
        }
    }

    pub(super) fn site(&self) -> &Arc<FtpSite> {
        &self.site
    }

    pub(super) fn conn(&mut self) -> &mut FtpConn {
        self.conn
            .as_mut()
            .expect("a lease holds its connection until it is dropped")
    }

    /// Runs one call on the connection. A failure is an error with a fixed text (`looks`: the call asks about a path, see
    /// [`from_reply`](super::error::from_reply)). The connection is spoiled by any failure but the server's answer.
    pub(super) fn ask<T>(&mut self, looks: bool, op: impl FnOnce(&mut FtpConn) -> FtpResult<T>) -> io::Result<T> {
        let conn = self
            .conn
            .as_mut()
            .expect("a lease holds its connection until it is dropped");

        match op(conn) {
            Ok(value) => {
                conn.used = Instant::now();

                Ok(value)
            }
            Err(error) => {
                if !in_step(&error) {
                    self.spoiled = true;
                }

                Err(conn.explain(&error, looks))
            }
        }
    }

    /// `error` of a data connection, as it is: the refusal of a certificate takes its place, and the connection is spoiled
    /// by anything that is not the server's answer (`kind` of the error says: a timeout or a lost connection).
    pub(super) fn data_failed(&mut self, error: io::Error) -> io::Error {
        self.spoiled = true;

        self.conn().refine(error)
    }

    /// Whether the connection was spoiled: it will be closed, not put away.
    pub(super) fn spoiled(&self) -> bool {
        self.spoiled
    }

    /// The connection is not to be used again: it timed out, or it is in the middle of something that was left.
    pub(super) fn spoil(&mut self) {
        self.spoiled = true;
    }

    /// Ends a transfer that is not finished: the control connection is cut first, so that dropping the transfer does not
    /// wait for the server's last reply, and the connection is closed.
    pub(super) fn abandon(&mut self, transfer: Transfer) {
        self.spoiled = true;

        if let Some(conn) = &self.conn {
            conn.cut();
        }

        drop(transfer);
    }
}

impl Drop for Leased {
    fn drop(&mut self) {
        if let Some(conn) = self.conn.take() {
            self.site.give_back(conn, self.spoiled);
        }
    }
}
