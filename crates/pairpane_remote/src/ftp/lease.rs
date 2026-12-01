//! A connection of a site that a caller is using: [`Leased`].

use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};

use suppaftp::types::{FtpError, FtpResult};

use super::conn::{FtpConn, Transfer};
use super::error::{code_of, from_reply, in_step};
use super::site::FtpSite;
use crate::error::{closed, timed_out};

/// A connection in use. It goes back to the site when it is dropped, unless it was spoiled.
pub(super) struct Leased {
    site: Arc<FtpSite>,
    conn: Option<FtpConn>,
    spoiled: bool,
}

impl Leased {
    pub(super) fn new(site: &Arc<FtpSite>, conn: FtpConn) -> Self {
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

    /// Runs one call on the connection, within the request limit on the clock: a connection that is still answering when
    /// the limit passes is shut down, and the call ends with `TimedOut`. A failure is an error with a fixed text (`looks`:
    /// the call asks about a path, see [`from_reply`](super::error::from_reply)). The connection is spoiled by any failure
    /// but the server's answer.
    pub(super) fn ask<T>(&mut self, looks: bool, op: impl FnOnce(&mut FtpConn) -> FtpResult<T>) -> io::Result<T> {
        let conn = self
            .conn
            .as_mut()
            .expect("a lease holds its connection until it is dropped");
        let watch = conn.watch(conn.request());
        let result = op(conn);
        let fired = watch.end();

        match result {
            Ok(value) if !fired => {
                conn.used = Instant::now();

                Ok(value)
            }
            Err(error) if !fired => {
                // What the call left of a data connection is gone with it.
                conn.cut.clear_data();

                if !in_step(&error) {
                    self.spoiled = true;
                }

                let error = conn.explain(&error, looks);

                Err(if self.site.is_closed() { closed() } else { error })
            }
            // The watch fired: the connection was shut down, whatever the call made of it.
            _ => {
                self.spoiled = true;

                Err(cut_short(&self.site))
            }
        }
    }

    /// Ends the transfer that is on its way, with the server's last reply (see [`ask`](Self::ask)).
    ///
    /// The copy of the data socket that the connection's cut holds is let go first: while it is held, closing the transfer
    /// does not close the data connection (no `FIN` goes out), and a server that sends its last reply only after the client
    /// closed it would wait for us while we wait for it.
    pub(super) fn finish(&mut self, transfer: Transfer) -> io::Result<()> {
        let cut = Arc::clone(&self.conn().cut);

        self.ask(false, move |_| {
            cut.clear_data();

            transfer.finish()
        })
    }

    /// The data connection of `transfer` was closed by the server: its last reply, which may say why, waited for `limit` at the
    /// most. `None` when the server says nothing in time, or says it was whole. The connection is not used again.
    pub(super) fn reply_after_loss(&mut self, transfer: Transfer, limit: Duration) -> Option<io::Error> {
        self.spoiled = true;

        let conn = self.conn();
        let cut = Arc::clone(&conn.cut);
        let watch = conn.watch(limit.min(conn.request()));

        cut.clear_data();

        let reply = transfer.finish();
        let fired = watch.end();

        cut.shutdown();

        match reply {
            Err(FtpError::UnexpectedResponse(response)) if !fired && !self.site.is_closed() => {
                Some(from_reply(code_of(&response), false))
            }
            _ => None,
        }
    }

    /// `error` of a data connection, as it is: the refusal of a certificate takes its place, and the connection is spoiled
    /// by anything that is not the server's answer (`kind` of the error says: a timeout or a lost connection).
    pub(super) fn data_failed(&mut self, error: io::Error) -> io::Error {
        self.spoiled = true;

        if self.site.is_closed() {
            return closed();
        }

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
            conn.cut.shutdown();
        }

        drop(transfer);

        if let Some(conn) = &self.conn {
            conn.cut.clear_data();
        }
    }
}

/// What a call that was shut down from outside says: the site was closed, or the limit of the call passed.
fn cut_short(site: &FtpSite) -> io::Error {
    if site.is_closed() { closed() } else { timed_out() }
}

impl Drop for Leased {
    fn drop(&mut self) {
        if let Some(conn) = self.conn.take() {
            self.site.give_back(conn, self.spoiled);
        }
    }
}
