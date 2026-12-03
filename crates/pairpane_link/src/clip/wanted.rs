//! Whether a clipboard that is being put is still wanted, which the sink asks right before it writes the system clipboard.
//!
//! The link waits for a sink for a limited time, and the device can be unpaired or turned away while the content comes
//! or while the sink works. A sink that is slow (a picture decoded in a helper process, a clipboard another program
//! holds) goes on after the link has stopped waiting, so it must not be believed to be wanted just because it was when it
//! began: the sender has been told it failed, or the device is gone, and what then lands on the clipboard of the user
//! would be something nobody sent them any more.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// A question the sink of a clipboard asks: is this still wanted? It is not once the link has stopped waiting for the
/// sink (its time is up, or the device was unpaired and the transfer closed), and not once the device is unpaired or its
/// clipboard turned away. A clone asks the same question, so it can go to the thread that writes.
#[derive(Clone)]
pub struct Wanted {
    given_up: Arc<AtomicBool>,
    allowed: Arc<dyn Fn() -> bool + Send + Sync>,
}

impl Wanted {
    /// A question whose answer is wanted while `allowed` says so, and until it is given up.
    pub fn new(allowed: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        Self {
            given_up: Arc::new(AtomicBool::new(false)),
            allowed: Arc::new(allowed),
        }
    }

    /// A clipboard that is wanted until it is given up (for a sink that is tried by itself).
    pub fn until_given_up() -> Self {
        Self::new(|| true)
    }

    /// Whether the clipboard is still wanted. It may take the locks of the device list and of the settings, so it is asked
    /// on a thread meant for blocking work, never on a task of the async runtime.
    pub fn is_wanted(&self) -> bool {
        !self.given_up.load(Ordering::Acquire) && (self.allowed)()
    }

    /// Says that the clipboard is not wanted any more, whatever else is true of the device.
    pub fn give_up(&self) {
        self.given_up.store(true, Ordering::Release);
    }
}

impl std::fmt::Debug for Wanted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Wanted")
            .field("given_up", &self.given_up.load(Ordering::Acquire))
            .finish_non_exhaustive()
    }
}

/// Gives the clipboard up when it is dropped: the link holds one while it waits for the sink, and whether the wait ends by
/// its time or by the transfer being cancelled (the device unpaired), what the sink still does is not wanted.
pub(super) struct GiveUp(pub(super) Wanted);

impl Drop for GiveUp {
    fn drop(&mut self) {
        self.0.give_up();
    }
}
