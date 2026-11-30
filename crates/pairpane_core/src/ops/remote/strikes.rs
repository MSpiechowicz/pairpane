//! What a transfer does with the items that fail because the server does not answer: it reports each, and gives up on a server
//! that fails three in a row, or is gone. And what it does when a folder of the server is seen to have been swapped: it
//! reports the item and ends the job. Shared by a download, an upload and a deletion.

use std::io;

use super::super::report::{Why, is_marked, marked};
use super::super::transfer::{Run, Stop};

/// Items in a row that fail because the server does not answer, after which the job gives up on it.
const MAX_STRIKES: u32 = 3;

/// The items in a row that failed for want of an answer.
#[derive(Default)]
pub(super) struct Strikes(u32);

/// What a failed item comes to.
enum Verdict {
    /// The job ends with the error itself, and the item is not reported apart (a server that is gone, an error that ends
    /// the job).
    Gone,
    /// The item is reported and the job goes on.
    Report,
    /// The item is reported and the server is given up on.
    GiveUp,
}

/// The error that ends a job at once, with the fixed text `text`: no item it comes up through reports it again.
pub(super) fn ends_job(kind: io::ErrorKind, text: &'static str) -> io::Error {
    marked(kind, Why::Ends, text)
}

impl Strikes {
    /// The server answered: the count begins again.
    pub(super) fn answered(&mut self) {
        self.0 = 0;
    }

    fn judge(&mut self, error: &io::Error) -> Verdict {
        // An error that ends the job was reported where it was given: each item above it only lets it through.
        if is_marked(error, Why::Ends) {
            return Verdict::Gone;
        }

        match error.kind() {
            // A server that is gone, and a walk that would hold more than it may, end the job: the next item fares no better.
            io::ErrorKind::NotConnected | io::ErrorKind::OutOfMemory => return Verdict::Gone,
            io::ErrorKind::TimedOut | io::ErrorKind::ConnectionAborted | io::ErrorKind::ConnectionRefused => {
                self.0 += 1
            }
            _ => self.0 = 0,
        }

        if self.0 >= MAX_STRIKES {
            Verdict::GiveUp
        } else {
            Verdict::Report
        }
    }
}

impl Run<'_> {
    /// Settles the item at `rel`, which came to `done`. A failure is reported and the job goes on, unless the server is
    /// gone or has stopped answering for several items in a row.
    pub(super) fn settle_item<T>(
        &mut self,
        strikes: &mut Strikes,
        rel: &str,
        done: Result<T, Stop>,
    ) -> Result<(), Stop> {
        match done {
            Ok(_) => {
                strikes.answered();

                Ok(())
            }
            Err(Stop::Cancelled) => Err(Stop::Cancelled),
            Err(Stop::Failed(error)) => self.item_failed(strikes, rel, error),
        }
    }

    /// [`Run::settle_item`] for an item that failed with `error`.
    pub(super) fn item_failed(&mut self, strikes: &mut Strikes, rel: &str, error: io::Error) -> Result<(), Stop> {
        match strikes.judge(&error) {
            Verdict::Gone => return Err(Stop::Failed(error)),
            Verdict::Report => self.fail(rel, &error),
            Verdict::GiveUp => {
                self.fail(rel, &error);

                return Err(ends_job(io::ErrorKind::TimedOut, "the server stopped answering").into());
            }
        }

        Ok(())
    }
}

impl Run<'_> {
    /// Reports the item `rel`, which was kept or changed in another folder (`error` says which), and ends the job with the
    /// fixed text `text`: after a swap each further change of the server is another chance for it to win the race between
    /// the check and the server's call, so nothing more is done to it. A cancel is still a cancel.
    pub(super) fn stopped_by_swap(&mut self, rel: &str, error: &io::Error, text: &'static str) -> Stop {
        self.fail(rel, error);

        if self.job.control.is_cancelled() {
            Stop::Cancelled
        } else {
            Stop::Failed(ends_job(io::ErrorKind::Other, text))
        }
    }

    /// [`Run::stopped_by_swap`] when `error` says that a folder is not where the walk went (see [`Why::Moved`]); `None` for
    /// any other error, a check that could not be made included, which is for the item alone.
    pub(super) fn stopped_if_moved(&mut self, rel: &str, error: &io::Error, text: &'static str) -> Option<Stop> {
        is_marked(error, Why::Moved).then(|| self.stopped_by_swap(rel, error, text))
    }

    /// What a check right before a change of the server that failed with `error` ends the item with: a folder that is not
    /// where the walk went ends the job (see [`Run::stopped_by_swap`]); a check that could not be made is for the item
    /// alone.
    pub(super) fn swapped_or_interrupted(&mut self, rel: &str, error: io::Error, text: &'static str) -> Stop {
        match self.stopped_if_moved(rel, &error, text) {
            Some(stop) => stop,
            None => self.interrupted(error),
        }
    }

    /// What a check right after a change of the server that failed with `error` ends the item with: as
    /// [`Run::swapped_or_interrupted`], and a check that could not be made is told by [`Run::removed_unchecked`].
    pub(super) fn swapped_or_unchecked(&mut self, rel: &str, error: io::Error, text: &'static str) -> Stop {
        match self.stopped_if_moved(rel, &error, text) {
            Some(stop) => stop,
            None => self.removed_unchecked(rel, error),
        }
    }
}
