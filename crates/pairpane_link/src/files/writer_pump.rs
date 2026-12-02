//! The task that sends the file of a [`DeviceWriter`](super::writer::DeviceWriter): the frames the writer hands over, the
//! message that ends the file, and what the device says to it.
//!
//! What the device says is taken by a task of its own, so it is heard whenever the sending waits and a frame that is being
//! written is never cut by it. The device may stop an upload at any point (the disk is full, it may not write here any more)
//! by saying why, and the first failure is kept for the writer.
//!
//! An upload that the device can take up again (see [`Resume`]) is told how many bytes of the file the device has written.
//! The bytes that were sent and are not told written are kept, and no more than [`WINDOW`] of them: the sending waits for
//! the device to say more are written (for the stall limit at most). When the connection is lost it goes on from what the
//! device says it has, as [`resume`](super::writer_resume) does.

use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Mutex};

use iroh::endpoint::{Connection, RecvStream, SendStream};
use pairpane_core::vfs::RemoteMeta;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::{Instant, timeout, timeout_at};

use super::client::{Inner, Limits};
use super::error::{closed, fail, lost, timed_out, unexpected};
use super::frame::{self, DATA, Frame, HEADER, MAX_CONTROL, STREAM_ABORT, STREAM_PARK, header};
use super::proto::{Message, UploadEnd, UploadMessage};
use super::token::Token;
use super::writer_resume::Recoveries;
use crate::link::ctx::lock;

/// The most bytes that are sent and not told written, which the writer keeps for a connection that is lost.
pub(super) const WINDOW: u64 = 8 * 1024 * 1024;

/// How long the task waits to hear why the device stopped an upload, after a write to it failed.
const EXPLANATION_WAIT: std::time::Duration = std::time::Duration::from_millis(500);

/// The messages of the device that are held ahead of the sending.
const HEARD_AHEAD: usize = 16;

/// What the writer hands to the task.
pub(super) enum Command {
    Data(Vec<u8>),
    Finish(UploadEnd, oneshot::Sender<io::Result<Reply>>),
}

/// What the device says of the file when it is whole.
pub(super) struct Reply {
    pub(super) meta: RemoteMeta,
    pub(super) meta_set: bool,
    pub(super) synced: bool,
}

/// What the device said on the stream, if anything: a frame, or the end of its half.
pub(super) type Said = io::Result<Option<Frame>>;

/// What the writer and the task share: the first failure of the task, kept so every later call says the same.
pub(super) type Failure = Arc<Mutex<Option<(io::ErrorKind, String)>>>;

/// What an upload that can be taken up again needs for that.
pub(super) struct Resume {
    pub(super) inner: Arc<Inner>,
    pub(super) path: String,
    pub(super) token: Token,
    /// The connection the upload is on.
    pub(super) conn: Connection,
}

/// The sending half of the stream, reset when it is dropped before the upload ended.
pub(super) struct Sending {
    pub(super) stream: SendStream,
    pub(super) ended: bool,
}

impl Sending {
    /// Gives this stream up and says the file is to be kept: the device parks it, as it does when the connection is lost
    /// (see [`STREAM_PARK`]). The connection, and the other streams on it, are not touched.
    pub(super) fn park(&mut self) {
        let _ = self.stream.reset(STREAM_PARK);
    }
}

impl Drop for Sending {
    fn drop(&mut self) {
        if !self.ended {
            let _ = self.stream.reset(STREAM_ABORT);
        }
    }
}

/// The receiving half, which is stopped when it is dropped.
struct Stopping(RecvStream);

impl Drop for Stopping {
    fn drop(&mut self) {
        // Nothing more is wanted of the stream (when it ended whole this does nothing).
        let _ = self.0.stop(STREAM_ABORT);
    }
}

/// What the device says on a stream, as the task that reads it gives it.
pub(super) struct Hearing {
    said: mpsc::Receiver<Said>,
    task: JoinHandle<()>,
}

impl Hearing {
    pub(super) fn start(recv: RecvStream) -> Self {
        let (tell, said) = mpsc::channel(HEARD_AHEAD);
        let task = tokio::spawn(async move {
            let mut recv = Stopping(recv);

            loop {
                let heard = frame::read_frame(&mut recv.0, MAX_CONTROL).await;
                let over = !matches!(heard, Ok(Some(_)));

                if tell.send(heard).await.is_err() || over {
                    return;
                }
            }
        });

        Self { said, task }
    }

    /// The next thing the device said; a connection that is lost when nothing more can come.
    pub(super) async fn next(&mut self) -> Said {
        self.said.recv().await.unwrap_or_else(|| Err(lost()))
    }
}

impl Drop for Hearing {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Both halves of the stream of an upload.
pub(super) struct Link {
    pub(super) send: Sending,
    pub(super) hear: Hearing,
}

impl Link {
    pub(super) fn new((stream, recv): (SendStream, RecvStream)) -> Self {
        Self {
            send: Sending { stream, ended: false },
            hear: Hearing::start(recv),
        }
    }
}

/// The bytes that were sent and that the device has not said it has written.
#[derive(Default)]
pub(super) struct Unacked {
    /// Where in the file the first byte kept is.
    base: u64,
    frames: VecDeque<Vec<u8>>,
    len: u64,
}

impl Unacked {
    fn push(&mut self, bytes: Vec<u8>) {
        self.len += bytes.len() as u64;
        self.frames.push_back(bytes);
    }

    /// Drops what the device says it has written. A number that is not between what is kept and what was sent (`sent`) is
    /// not one a device says.
    pub(super) fn acknowledge(&mut self, have: u64, sent: u64) -> io::Result<()> {
        if have < self.base || have > sent {
            return Err(unexpected());
        }

        while have > self.base {
            let Some(front) = self.frames.front_mut() else {
                break;
            };
            let take = (have - self.base).min(front.len() as u64);

            if take as usize == front.len() {
                self.frames.pop_front();
            } else {
                front.drain(..take as usize);
            }
            self.base += take;
            self.len -= take;
        }

        Ok(())
    }

    /// Where in the file the first byte kept is: how many bytes the device has said it has written.
    pub(super) fn base(&self) -> u64 {
        self.base
    }

    /// The frames that are kept, in order.
    pub(super) fn frames(&self) -> impl Iterator<Item = &[u8]> {
        self.frames.iter().map(Vec::as_slice)
    }
}

/// A frame of bytes as it is sent.
pub(super) fn framed(bytes: &[u8]) -> Vec<u8> {
    let mut whole = Vec::with_capacity(HEADER + bytes.len());
    whole.extend_from_slice(&header(DATA, bytes.len()));
    whole.extend_from_slice(bytes);

    whole
}

/// What the task sends, and what it keeps for a connection that is lost.
pub(super) struct Session {
    pub(super) link: Link,
    pub(super) unacked: Unacked,
    /// How many bytes of the file were handed to the stream.
    pub(super) sent: u64,
    pub(super) limits: Limits,
    pub(super) resume: Option<Resume>,
    /// How the upload went on after the connections it lost.
    pub(super) recoveries: Recoveries,
}

/// Sends the frames the writer hands over, ending with the message that ends the file and what the device answers to it.
/// The first failure is kept for the writer.
pub(super) async fn pump(
    streams: (SendStream, RecvStream),
    resume: Option<Resume>,
    mut taken: mpsc::Receiver<Command>,
    limits: Limits,
    failure: Failure,
) {
    let mut session = Session {
        link: Link::new(streams),
        unacked: Unacked::default(),
        sent: 0,
        limits,
        resume,
        recoveries: Recoveries::default(),
    };

    if let Err(error) = session.run(&mut taken).await {
        *lock(&failure) = Some((error.kind(), error.to_string()));
    }
}

impl Session {
    async fn run(&mut self, taken: &mut mpsc::Receiver<Command>) -> io::Result<()> {
        loop {
            let command = tokio::select! {
                biased;
                said = self.link.hear.next() => {
                    self.heard(said).await?;
                    continue;
                }
                command = taken.recv() => command,
            };

            match command {
                // The writer is gone.
                None => return Err(closed()),
                Some(Command::Data(bytes)) => self.send_data(bytes).await?,
                Some(Command::Finish(end, reply)) => {
                    let answer = self.finish(end).await;

                    let kept = answer
                        .as_ref()
                        .err()
                        .map(|error| io::Error::new(error.kind(), error.to_string()));
                    let _ = reply.send(answer);

                    return kept.map_or(Ok(()), Err);
                }
            }
        }
    }

    /// Sends a frame of bytes, after room is made for it among the bytes that are kept.
    async fn send_data(&mut self, bytes: Vec<u8>) -> io::Result<()> {
        self.make_room(bytes.len() as u64).await?;

        let whole = framed(&bytes);
        self.sent += bytes.len() as u64;
        if self.resume.is_some() {
            self.unacked.push(bytes);
        }

        match timeout(
            self.limits.stall,
            frame::write_whole(&mut self.link.send.stream, &whole),
        )
        .await
        {
            Ok(Ok(())) => Ok(()),
            // The connection is lost: the frame is among what is kept, and is sent again with the rest.
            Ok(Err(error)) if self.can_resume(&error) => self.recover().await,
            // The device stopped taking the bytes: it may have said why.
            Ok(Err(error)) => Err(self.explained(error).await),
            // Nothing is taken: a connection that is not alive (the network went away without closing it), which is
            // lost as well.
            Err(_) => match self.stalled() {
                error if self.can_resume(&error) => self.recover().await,
                error => Err(error),
            },
        }
    }

    /// What a wait that went on for the stall limit is. On an upload that can go on after a connection is lost it is
    /// one that is lost, and only its stream is given up: the connection is shared with the other calls of the device
    /// (listings, reads, other uploads), which a close would fail, so it is left as it is, and the file is taken up again
    /// on another stream of it. A connection that is dead too gives no answer to that, and is let go of then (see
    /// [`writer_resume`](super::writer_resume)). On any other upload it is `TimedOut`.
    fn stalled(&mut self) -> io::Error {
        if self.resume.is_none() {
            return timed_out();
        }

        self.link.send.park();

        lost()
    }

    /// Waits until the bytes that are kept and `len` more are no more than [`WINDOW`]: until the device says it has written
    /// some of them.
    async fn make_room(&mut self, len: u64) -> io::Result<()> {
        while self.resume.is_some() && self.unacked.len + len > WINDOW {
            let said = match timeout(self.limits.stall, self.link.hear.next()).await {
                Ok(said) => said,
                // The device has said nothing for the stall limit, and what is kept does not go down: it is not there.
                Err(_) => Err(self.stalled()),
            };

            self.heard(said).await?;
        }

        Ok(())
    }

    /// What the device said while nothing was asked of it: how far the file is written, or why the upload is stopped.
    pub(super) async fn heard(&mut self, said: Said) -> io::Result<()> {
        match said {
            Ok(Some(Frame::Json(bytes))) => match serde_json::from_slice::<Message>(&bytes) {
                Ok(Message::Have(have)) if self.resume.is_some() => self.unacked.acknowledge(have, self.sent),
                Ok(Message::Error(kind)) => Err(kind.to_io()),
                _ => Err(unexpected()),
            },
            Ok(Some(Frame::Data(_))) => Err(unexpected()),
            Ok(None) => Err(fail(io::ErrorKind::UnexpectedEof, "the answer ended early")),
            Err(error) if self.can_resume(&error) => self.recover().await,
            Err(error) => Err(error),
        }
    }

    /// Whether `error` is a connection that was lost, on an upload that can go on after one.
    pub(super) fn can_resume(&self, error: &io::Error) -> bool {
        self.resume.is_some() && error.kind() == io::ErrorKind::ConnectionAborted
    }

    /// Sends the message that ends the file and the end of the stream, and takes the answer; after a connection that is lost,
    /// the file is taken up again and the end is sent again.
    async fn finish(&mut self, end: UploadEnd) -> io::Result<Reply> {
        loop {
            match self.try_finish(&end).await {
                Err(error) if self.can_resume(&error) => self.recover().await?,
                other => return other,
            }
        }
    }

    async fn try_finish(&mut self, end: &UploadEnd) -> io::Result<Reply> {
        let written = timeout(
            self.limits.stall,
            frame::write_json(
                &mut self.link.send.stream,
                &UploadMessage::Finish(end.clone()),
                MAX_CONTROL,
            ),
        )
        .await;
        match written {
            Ok(Ok(())) => {}
            Ok(Err(error)) if self.can_resume(&error) => return Err(error),
            Ok(Err(error)) => return Err(self.explained(error).await),
            Err(_) => return Err(self.stalled()),
        }

        self.link.send.stream.finish().map_err(|_| lost())?;
        self.link.send.ended = true;

        let until = Instant::now() + self.limits.finish;
        loop {
            let said = timeout_at(until, self.link.hear.next())
                .await
                .map_err(|_| timed_out())?;

            if let Some(reply) = self.reply_of(said)? {
                return Ok(reply);
            }
        }
    }

    /// The answer to the end of the file; `None` for how far the file is written, which comes before it.
    fn reply_of(&mut self, said: Said) -> io::Result<Option<Reply>> {
        let Some(Frame::Json(bytes)) = said? else {
            return Err(unexpected());
        };

        match serde_json::from_slice::<Message>(&bytes) {
            Ok(Message::Written { meta, meta_set, synced }) => Ok(Some(Reply {
                meta: meta.into(),
                meta_set,
                synced,
            })),
            Ok(Message::Have(have)) if self.resume.is_some() => {
                self.unacked.acknowledge(have, self.sent)?;

                Ok(None)
            }
            Ok(Message::Error(kind)) => Err(kind.to_io()),
            _ => Err(unexpected()),
        }
    }

    /// Why a write failed: what the device said of it, if it says so now, else the failure of the write.
    pub(super) async fn explained(&mut self, error: io::Error) -> io::Error {
        let until = Instant::now() + EXPLANATION_WAIT;

        // How far the file is written may come first.
        while let Ok(said) = timeout_at(until, self.link.hear.next()).await {
            let Ok(Some(Frame::Json(bytes))) = said else {
                break;
            };

            match serde_json::from_slice::<Message>(&bytes) {
                Ok(Message::Have(_)) => {}
                Ok(Message::Error(kind)) => return kind.to_io(),
                _ => break,
            }
        }

        error
    }
}

#[cfg(test)]
mod tests {
    use super::Unacked;

    #[test]
    fn what_the_device_has_written_is_dropped_and_what_it_says_must_lie_between_what_is_kept_and_what_was_sent() {
        let mut kept = Unacked::default();
        kept.push(vec![1; 100]);
        kept.push(vec![2; 50]);

        kept.acknowledge(120, 150).unwrap();
        assert_eq!((kept.len, kept.base), (30, 120));
        assert_eq!(kept.frames().map(<[u8]>::len).collect::<Vec<_>>(), [30]);

        // Not less than what was said, not more than what was sent.
        assert!(kept.acknowledge(119, 150).is_err());
        assert!(kept.acknowledge(151, 150).is_err());
        kept.acknowledge(120, 150).unwrap();

        kept.acknowledge(150, 150).unwrap();
        assert_eq!((kept.len, kept.frames().count()), (0, 0));
    }
}
