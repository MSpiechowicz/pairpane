//! The blocking facade over the async connection: the callers of a site are plain threads (the listing engine's, the
//! transfer jobs'), none of them a thread of the runtime, so a call runs its future on the runtime of the link and waits
//! for the result on the calling thread.
//!
//! A call must not be made from a thread of the runtime itself (it would block the thread a future needs). A thread that
//! `spawn_blocking` made is fine.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use tokio::runtime::Handle;

use super::error::{cancelled, closed};

/// How often a waiting call looks at its flag.
pub(super) const TICK: Duration = Duration::from_millis(50);

/// Runs `work` on the runtime and waits for it. With a `cancel` flag the call ends with `Interrupted` within [`TICK`] of
/// the flag being set, and the work is stopped (its future is dropped, which resets the stream it waits on). A runtime
/// that is shut down meanwhile ends the call with `NotConnected`. Every future given here ends by itself: each step of it
/// has a limit.
pub(super) fn call<T, F>(handle: &Handle, cancel: Option<&AtomicBool>, work: F) -> io::Result<T>
where
    T: Send + 'static,
    F: Future<Output = io::Result<T>> + Send + 'static,
{
    if cancel.is_some_and(|flag| flag.load(Ordering::Acquire)) {
        return Err(cancelled());
    }

    let (send, receive) = mpsc::sync_channel(1);
    let task = handle.spawn(async move {
        // The caller is gone only when it stopped waiting; nothing is left to tell it.
        let _ = send.send(work.await);
    });

    let Some(cancel) = cancel else {
        return receive.recv().unwrap_or_else(|_| Err(closed()));
    };

    loop {
        match receive.recv_timeout(TICK) {
            Ok(result) => return result,
            Err(RecvTimeoutError::Disconnected) => return Err(closed()),
            Err(RecvTimeoutError::Timeout) if cancel.load(Ordering::Acquire) => {
                task.abort();
                return Err(cancelled());
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}
