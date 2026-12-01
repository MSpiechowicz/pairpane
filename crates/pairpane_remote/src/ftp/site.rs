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
//! middle of a transfer (see [`Leased::spoil`]). Every exchange on a connection in use is watched (see
//! [`watch`](super::watch)): a server that answers a byte at a time does not hold it past the request limit, and closing the
//! site shuts down the connections in use, so that a call that waits on one ends at once. That holds for a connection that is
//! being opened (from the moment its TCP connection is made, and the wait for that one ends too) or asked whether it is still
//! alive, as for one that is lent out.

use std::io;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use pairpane_core::archive::Password;
use pairpane_core::model::{ConnectOutcome, SiteId};
use tokio::runtime::Handle;
use tokio::sync::watch;

use super::conn::{Dial, FtpConn, Opened, open};
use super::learned::Learned;
use super::lease::Leased;
use super::look::Lookups;
use super::tls::Tls;
use super::watch::Cut;
use super::{Limits, MAX_CONNECTIONS};
use crate::error::{closed, fail};
use crate::pin::CertPin;
use crate::site::{Failed, SiteKey};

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
    /// Says to the connections that are being opened that the site is closed (the other end is in the site's [`Dial`]).
    pub(super) closing: watch::Sender<bool>,
}

/// The connections of a site: the ones put away, and how many exist.
struct State {
    idle: Vec<FtpConn>,
    /// The ones put away and the ones in use (and the ones being opened).
    open: usize,
    /// Of those, the ones that are being opened: not yet known to be there.
    opening: usize,
    /// The most there may be: [`MAX_CONNECTIONS`], or fewer for a server that has no room for more.
    limit: usize,
    /// When the limit was lowered, or raised again by one: it is raised again by one after [`Limits::recover`].
    lowered: Option<Instant>,
    /// What shuts down each connection that is in use, being opened or being asked whether it is alive, for
    /// [`FtpSite::close`].
    in_use: Vec<Arc<Cut>>,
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
    /// What the connections found out about the server (see [`Learned`]).
    pub(super) learned: Learned,
    dial: Dial,
    password: Option<Password>,
    state: Mutex<State>,
    /// Signalled when a connection is put away or gone, for the callers that wait for one.
    ready: Condvar,
    /// The last time opening a connection failed, and why.
    failed: Failed,
    closing: watch::Sender<bool>,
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
            learned: Learned::new(fresh.conn.exact(), fresh.conn.secure),
            dial: fresh.dial,
            password: fresh.password,
            state: Mutex::new(State {
                idle: vec![fresh.conn],
                open: 1,
                opening: 0,
                limit: MAX_CONNECTIONS,
                lowered: None,
                in_use: Vec::new(),
                closed: false,
            }),
            ready: Condvar::new(),
            failed: Failed::default(),
            closing: fresh.closing,
        }
    }

    /// The pin this site was opened with (`Tls::pin`), which its connections accept the certificate by. `None` for
    /// plain FTP and for a site opened without a pin.
    pub(crate) fn pin(&self) -> Option<CertPin> {
        self.dial.tls.as_ref().and_then(Tls::pin)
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
        self.failed.clear();
    }

    pub(super) fn is_closed(&self) -> bool {
        self.state().closed
    }

    /// The limit of a request, which also ends the wait for a free connection.
    pub(super) fn request(&self) -> Duration {
        self.dial.config.timeouts.request
    }

    /// The runtime of the site, for what is done in the background.
    pub(super) fn runtime(&self) -> &Handle {
        &self.dial.runtime
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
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

            self.recover(&mut state);

            if let Some(mut conn) = state.idle.pop() {
                drop(state);

                if conn.used.elapsed() < PROBE_AFTER || self.probed(&mut conn) {
                    return self.lend(conn);
                }

                state = self.state();
                state.open = state.open.saturating_sub(1);
                self.ready.notify_one();

                continue;
            }

            if state.open < state.limit {
                self.failed.recent()?;
                state.open += 1;
                state.opening += 1;
                drop(state);

                let opened = self.reopen();

                state = self.state();
                state.opening = state.opening.saturating_sub(1);

                match opened {
                    Ok(conn) => {
                        drop(state);

                        return self.admit(conn);
                    }
                    Err(error) => {
                        state.open = state.open.saturating_sub(1);

                        // The site was closed while the connection was being opened: that is what ended it.
                        if state.closed {
                            drop(state);
                            self.ready.notify_one();

                            return Err(closed());
                        }

                        // The server has no room for another connection: keep to the ones that are there (not the ones
                        // that other calls are still opening, which may turn out to fit), and wait for one.
                        let there = state.open.saturating_sub(state.opening);

                        if error.kind() == io::ErrorKind::QuotaExceeded && there > 0 {
                            state.limit = there;
                            state.lowered = Some(Instant::now());

                            continue;
                        }

                        drop(state);
                        self.ready.notify_one();
                        self.failed.set(&error);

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

    /// Takes back a limit that a server's `421` lowered: all of it when no connection is left, else one connection more each
    /// time [`Limits::recover`] has passed (a server that has room again is found out, a server that does not lowers it
    /// again).
    fn recover(&self, state: &mut State) {
        if state.open == 0 {
            state.limit = MAX_CONNECTIONS;
            state.lowered = None;

            return;
        }

        let Some(since) = state.lowered else {
            return;
        };

        if since.elapsed() >= self.limits.recover {
            state.limit = (state.limit + 1).min(MAX_CONNECTIONS);
            state.lowered = (state.limit < MAX_CONNECTIONS).then(Instant::now);
        }
    }

    /// Gives `conn` (counted in the site already) to a caller; not when the site is closed meanwhile. From now on the site
    /// can shut it down (it could already, if the connection was opened or asked about for this call).
    fn lend(self: &Arc<Self>, conn: FtpConn) -> io::Result<Leased> {
        let mut state = self.state();

        if state.closed {
            state.open = state.open.saturating_sub(1);
            state.in_use.retain(|cut| !Arc::ptr_eq(cut, &conn.cut));

            drop(state);
            self.ready.notify_one();

            return Err(closed());
        }

        if !state.in_use.iter().any(|cut| Arc::ptr_eq(cut, &conn.cut)) {
            state.in_use.push(Arc::clone(&conn.cut));
        }

        drop(state);

        Ok(Leased::new(self, conn))
    }

    /// Has the site keep `cut` to shut down when it is closed. `NotConnected` if it is closed already.
    fn track(&self, cut: &Arc<Cut>) -> io::Result<()> {
        let mut state = self.state();

        if state.closed {
            return Err(closed());
        }

        if !state.in_use.iter().any(|kept| Arc::ptr_eq(kept, cut)) {
            state.in_use.push(Arc::clone(cut));
        }

        Ok(())
    }

    /// The site no longer keeps `cut`.
    fn untrack(&self, cut: &Arc<Cut>) {
        self.state().in_use.retain(|kept| !Arc::ptr_eq(kept, cut));
    }

    /// Whether a connection that was put away a while ago is still alive; the site can shut it down while it is asked. One
    /// that is not alive (or the site is closed) is not kept.
    fn probed(&self, conn: &mut FtpConn) -> bool {
        if self.track(&conn.cut).is_err() {
            return false;
        }

        let alive = conn.probe();

        if !alive {
            self.untrack(&conn.cut);
        }

        alive
    }

    /// A connection that was opened for a caller; not given out when the site was closed meanwhile.
    fn admit(self: &Arc<Self>, conn: FtpConn) -> io::Result<Leased> {
        self.failed.clear();

        self.lend(conn)
    }

    /// A new connection, with the sign-in the user gave: no question is asked, and a server that asks for one now (it
    /// changed, or the password was changed) is refused with `PermissionDenied`.
    fn reopen(&self) -> io::Result<FtpConn> {
        let mut tracked = None;
        let opened = open(&self.dial, self.password.as_ref(), |cut| {
            self.track(cut)?;
            tracked = Some(Arc::clone(cut));

            Ok(())
        });

        match opened {
            Ok(Opened::Open { conn, .. }) => {
                tracing::debug!(site = self.id.0, "a connection to a site was opened");

                if !conn.exact() {
                    self.learned.lacks_exact();
                }

                Ok(*conn)
            }
            other => {
                // Nothing came of it: the site has no use for the means to shut it down.
                if let Some(cut) = tracked {
                    self.untrack(&cut);
                }

                match other {
                    Err(error) => Err(error),
                    _ => Err(fail(
                        io::ErrorKind::PermissionDenied,
                        "the server no longer accepts the sign-in",
                    )),
                }
            }
        }
    }

    /// A connection that is done with: put away when it is whole, closed when it is not (or the site is).
    pub(super) fn give_back(&self, mut conn: FtpConn, spoiled: bool) {
        let mut state = self.state();

        state.in_use.retain(|cut| !Arc::ptr_eq(cut, &conn.cut));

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

    /// Closes the site for good; calls that come later fail. A connection in use, being opened or being asked whether it is
    /// alive is shut down at once (what waits on it ends with `NotConnected`) and closed when it is given back.
    pub(crate) async fn close(&self) {
        let (idle, busy) = {
            let mut state = self.state();
            let idle = std::mem::take(&mut state.idle);

            state.closed = true;
            state.open = state.open.saturating_sub(idle.len());

            (idle, state.in_use.clone())
        };

        // The ones that are waiting for a server to be reached stop waiting; the ones that are connected are shut down.
        self.closing.send_replace(true);

        for cut in busy {
            cut.shutdown();
        }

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
