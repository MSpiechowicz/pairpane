//! Taking an upload up again after its connection was lost.
//!
//! The device keeps the file of an upload that can be taken up again for a minute (see [`parked`](super::parked)). The task
//! of a writer makes a new connection, for up to [`Limits::reconnect`] (trying again every [`Limits::retry`]), asks the device
//! to `resume` the file under the token it gave, and is told how many bytes of it the device has. When that is not less than
//! what the writer still keeps (see [`Unacked`](super::writer_pump::Unacked)) and not more than it sent, it sends what follows
//! and goes on; any other number, or an answer that says the file is not there, ends the upload as a lost connection does. A
//! connection that the device closed because it does not have this one paired (or has too many of it), a site that was closed
//! and any answer that is not a lost connection are not tried again. This is the one request that is repeated after a lost
//! connection even though it changes something: it names the file it is about.
//!
//! An upload that stalled gave up its stream only (see [`STREAM_PARK`](super::frame::STREAM_PARK)), so the connection is
//! the one that other calls of the device are on and is used for the next try; it is let go of (not closed) when a try on
//! it gets no answer. A device that takes an upload up and drops it again, [`MOST_WITHOUT_PROGRESS`] times in a row with
//! nothing more written, is not given another try.

use std::io;
use std::sync::Arc;

use iroh::endpoint::Connection;
use tokio::time::{Instant, sleep, timeout};

use super::client_write::begin;
use super::error::{closed, lost, not_resumed, unexpected};
use super::frame;
use super::proto::{Message, Request};
use super::writer_pump::{Link, Session, framed};

/// The most times in a row an upload is taken up again with the device saying no more of the file written than the last
/// time (see [`Recoveries`]).
const MOST_WITHOUT_PROGRESS: u32 = 3;

/// What the times an upload was taken up again came to, so a device that takes it up and drops it again, again and
/// again, does not hold the writer for ever: each time has a window of its own, so it is the writing that must go on
/// between them.
#[derive(Default)]
pub(super) struct Recoveries {
    /// How many bytes the device said it had written when the upload was last taken up again.
    acknowledged: u64,
    /// How many times in a row it was taken up since the device said more than that.
    without_progress: u32,
}

impl Recoveries {
    /// Counts one more time that the upload is to be taken up, given how many bytes the device has said it has written now:
    /// whether it may be, which it may not after [`MOST_WITHOUT_PROGRESS`] times with nothing more said written.
    fn allow(&mut self, acknowledged: u64) -> bool {
        if acknowledged > self.acknowledged {
            self.without_progress = 0;
        }
        if self.without_progress >= MOST_WITHOUT_PROGRESS {
            return false;
        }

        self.without_progress += 1;

        true
    }
}

/// Why a step of taking an upload up again did not work.
enum Attempt {
    /// It may work later, on the same connection.
    Again,
    /// It may work later, on another connection: the one it was tried on is lost, or gives no answer.
    Dead,
    /// It never will.
    Over(io::Error),
}

/// Sorts the error of a step: a connection that is not there yet, or that is lost, is tried again.
fn sort(error: io::Error) -> Attempt {
    use io::ErrorKind::{ConnectionAborted, ConnectionReset, NotConnected, ResourceBusy, TimedOut, UnexpectedEof};

    match error.kind() {
        NotConnected | ResourceBusy => Attempt::Again,
        ConnectionAborted | ConnectionReset | TimedOut | UnexpectedEof => Attempt::Dead,
        _ => Attempt::Over(error),
    }
}

impl Session {
    /// Takes the upload up again on a new connection and sends what the device does not have. A connection that could not be
    /// made again in time is told as one that was lost.
    ///
    /// A device that takes the upload up and drops it again with nothing more written, [`MOST_WITHOUT_PROGRESS`] times in a
    /// row, does not get another time: the upload fails as one that could not be taken up again.
    pub(super) async fn recover(&mut self) -> io::Result<()> {
        if !self.recoveries.allow(self.unacked.base()) {
            return Err(not_resumed());
        }

        let until = Instant::now() + self.limits.reconnect;

        loop {
            match self.reattach().await {
                Ok(()) => {
                    // What the device says it has is what it must be seen to go beyond.
                    self.recoveries.acknowledged = self.unacked.base();

                    return Ok(());
                }
                Err(Attempt::Over(error)) => return Err(error),
                Err(Attempt::Again | Attempt::Dead) => {}
            }

            if Instant::now() + self.limits.retry >= until {
                return Err(not_resumed());
            }
            sleep(self.limits.retry).await;
        }
    }

    async fn reattach(&mut self) -> Result<(), Attempt> {
        let Some(resume) = &self.resume else {
            return Err(Attempt::Over(lost()));
        };
        let inner = Arc::clone(&resume.inner);

        // A connection that is lost is not kept (the kept one is made new when it is closed). One that is open is used
        // again: an upload that gave up its stream because it stalled did not lose the connection, which other calls
        // are on.
        if let Some(refused) = inner.refusal(&resume.conn) {
            return Err(Attempt::Over(refused));
        }
        if inner.is_closed() {
            return Err(Attempt::Over(closed()));
        }

        let conn = inner.connection().await.map_err(sort)?;

        match self.take_up(&conn).await {
            // A connection that gave no answer is not used again, and the one that is made next is the next one's too. It
            // is let go of and not closed: a call that is on it may still be answered, and one that is not fails by its
            // own limit.
            Err(Attempt::Dead) => {
                inner.drop_connection(&conn);

                Err(Attempt::Dead)
            }
            done => done,
        }
    }

    /// Asks the device on `conn` to take the upload up, and sends what it does not have.
    async fn take_up(&mut self, conn: &Connection) -> Result<(), Attempt> {
        let Some(resume) = &self.resume else {
            return Err(Attempt::Over(lost()));
        };
        let request = Request::Resume {
            path: resume.path.clone(),
            token: resume.token,
        };
        let (send, recv, answer) = begin(conn, request, self.limits).await.map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                Attempt::Over(not_resumed())
            } else {
                sort(error)
            }
        })?;

        let Message::Resumed { have } = answer else {
            return Err(Attempt::Over(unexpected()));
        };
        // A device that has less than was acknowledged, or more than was sent, is not the file that was sent.
        if self.unacked.acknowledge(have, self.sent).is_err() {
            return Err(Attempt::Over(not_resumed()));
        }

        let mut link = Link::new((send, recv));
        if let Err(failed) = self.replay(&mut link).await {
            // The device has the stream, and keeps the file for the next try instead of removing it.
            link.send.park();

            return Err(failed);
        }
        self.link = link;
        if let Some(resume) = &mut self.resume {
            resume.conn = conn.clone();
        }

        Ok(())
    }

    /// Sends the bytes that are kept on the stream of a new connection.
    async fn replay(&self, link: &mut Link) -> Result<(), Attempt> {
        for kept in self.unacked.frames() {
            let sent = timeout(
                self.limits.stall,
                frame::write_whole(&mut link.send.stream, &framed(kept)),
            )
            .await;

            match sent {
                Ok(Ok(())) => {}
                Ok(Err(error)) => return Err(sort(error)),
                Err(_) => return Err(Attempt::Dead),
            }
        }

        Ok(())
    }
}
