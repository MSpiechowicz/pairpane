//! The wait of a parked upload for its device: one timer for each token, however often the upload is parked and taken
//! up.
//!
//! The first time an upload is parked it is given [`window`]. It is taken up and parked again by the same token any
//! number of times, and those do not make a timer each (a device that takes it up and drops it again in a loop would
//! leave one sleeping for each turn): the timer that is there goes on, and the deadline stays where it was, unless the
//! file has more bytes than the last time it was parked, which is progress and gives a new window. So an upload that is
//! only taken up and dropped is removed when its first window is over, and one that goes forward has a window after
//! each time it did. The timer is gone with the upload: when it is removed, finished or given up, the timer is stopped,
//! and it stops itself when its deadline finds the upload under way (a re-park then starts one again, with the deadline
//! that is there).

use std::sync::{Arc, Weak};

use iroh::EndpointId;
use tokio::task::AbortHandle;
use tokio::time::{Instant, sleep_until};

use super::{Parked, Parking, Slot, Table, window};
use crate::files::token::Token;
use crate::link::ctx::{Ctx, lock};

/// What waits for one token.
pub(super) struct Timer {
    /// When the upload is removed if it is still parked.
    deadline: Instant,
    /// How many bytes the file had when the deadline was last set.
    bytes: u64,
    /// Which timer this is, for a task that was stopped too late to know it is not the one that is wanted.
    id: u64,
    /// The task that sleeps until the deadline; `None` when there is none (the deadline came while the upload was under
    /// way).
    task: Option<AbortHandle>,
}

impl Drop for Timer {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

/// What a timer finds when its deadline comes.
enum Due {
    /// It is not wanted any more.
    Over,
    /// The deadline moved: it sleeps until it.
    Later(Instant),
    /// The upload is still parked: it is removed.
    Remove(Box<Parked>),
}

impl Table {
    /// Notes that the upload under `key`, with `bytes` in its file, was parked: it has a timer, a new one only when
    /// there is none.
    pub(super) fn arm(&mut self, ctx: &Arc<Ctx>, key: (EndpointId, Token), bytes: u64) {
        let fresh = Instant::now() + window(ctx);
        let timer = self.timers.entry(key).or_insert(Timer {
            deadline: fresh,
            bytes,
            id: 0,
            task: None,
        });

        if bytes > timer.bytes {
            timer.deadline = fresh;
            timer.bytes = bytes;
        }
        if timer.task.is_some() {
            return;
        }

        self.clock += 1;
        timer.id = self.clock;
        #[cfg(test)]
        {
            self.timers_made += 1;
        }
        timer.task = Some(
            ctx.runtime
                .spawn(sleep_then_remove(Arc::downgrade(ctx), key, timer.id))
                .abort_handle(),
        );
    }
}

/// Sleeps until the deadline of the timer `id` of `key`, as often as the deadline moved, and removes the upload if it
/// is still parked then.
async fn sleep_then_remove(weak: Weak<Ctx>, key: (EndpointId, Token), id: u64) {
    loop {
        // The service is not held while the timer sleeps: one that has ended has taken its files with it.
        let Some(ctx) = weak.upgrade() else {
            return;
        };

        let due = ctx.parking.due(&key, id);
        drop(ctx);

        match due {
            Due::Over => return,
            Due::Later(deadline) => sleep_until(deadline).await,
            Due::Remove(parked) => {
                // The removal is on a thread for blocking work that is not counted among the calls of a device (see
                // `guarded`): it is bounded by what is parked, at most [`MAX_PER_DEVICE`] a device and [`MAX_TOTAL`] in
                // all, and a file is removed once.
                if let Some(ctx) = weak.upgrade() {
                    tokio::task::spawn_blocking(move || parked.discard(&ctx.made));
                }

                return;
            }
        }
    }
}

impl Parking {
    /// What the timer `id` of `key` does now.
    fn due(&self, key: &(EndpointId, Token), id: u64) -> Due {
        let mut table = lock(&self.table);

        let Some(timer) = table.timers.get_mut(key).filter(|timer| timer.id == id) else {
            return Due::Over;
        };
        if Instant::now() < timer.deadline {
            return Due::Later(timer.deadline);
        }

        match table.slots.get(key) {
            Some(Slot::Parked(_)) => match table.remove(&key.0, key.1) {
                Some(parked) => Due::Remove(parked),
                None => Due::Over,
            },
            // Under way: it is parked again, or ends, by itself. A later park starts a timer, with this deadline.
            _ => {
                if let Some(timer) = table.timers.get_mut(key) {
                    timer.task = None;
                }

                Due::Over
            }
        }
    }

    /// How many timers were started, and how many wait (a token has one at most).
    #[cfg(test)]
    pub(crate) fn timers(&self) -> (usize, usize) {
        let table = lock(&self.table);

        (table.timers_made, table.timers.len())
    }
}
