//! What a transfer does with the items that fail because the server does not answer: it reports each, and gives up on a server
//! that fails three in a row, or is gone. Shared by a download and an upload.

use std::io;

use super::super::report::refusal;
use super::super::transfer::{Run, Stop};

/// Items in a row that fail because the server does not answer, after which the job gives up on it.
const MAX_STRIKES: u32 = 3;

/// The items in a row that failed for want of an answer.
#[derive(Default)]
pub(super) struct Strikes(u32);

/// What a failed item comes to.
enum Verdict {
    /// The job ends with the error itself, and the item is not reported apart.
    Gone,
    /// The item is reported and the job goes on.
    Report,
    /// The item is reported and the server is given up on.
    GiveUp,
}

impl Strikes {
    /// The server answered: the count begins again.
    pub(super) fn answered(&mut self) {
        self.0 = 0;
    }

    fn judge(&mut self, error: &io::Error) -> Verdict {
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

                return Err(refusal(io::ErrorKind::TimedOut, "the server stopped answering").into());
            }
        }

        Ok(())
    }
}
