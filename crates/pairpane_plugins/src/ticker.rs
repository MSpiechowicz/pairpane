//! The clock that makes plugin calls interruptible: one lazy thread that advances the engine's epoch every 10 ms, but only
//! while a call is running.
//!
//! Wasmtime's epoch interruption lets generated code check, at loop heads and function entries, whether the engine's epoch
//! has moved past the store's deadline. Something has to move the epoch. This thread is started by the first call, sleeps
//! on a condition variable while no call is in flight (no wake-ups at all when idle) and ends when the last owner of the
//! [`Ticker`] is dropped.

use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use wasmtime::Engine;

/// The interval between two epoch increments; also the resolution of timeouts and of cancelling.
pub(crate) const TICK: Duration = Duration::from_millis(10);

struct State {
    /// Calls that are running now.
    in_flight: usize,
    /// The thread has been started.
    started: bool,
    /// The last owner is gone; the thread ends.
    closed: bool,
}

struct Inner {
    engine: Engine,
    state: Mutex<State>,
    wake: Condvar,
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Owns the epoch thread of one engine. Dropping it stops the thread.
pub(crate) struct Ticker {
    inner: Arc<Inner>,
}

/// Held for the length of one call; the epoch ticks while any is held.
pub(crate) struct Running<'a> {
    inner: &'a Inner,
}

impl Ticker {
    pub(crate) fn new(engine: Engine) -> Self {
        Self {
            inner: Arc::new(Inner {
                engine,
                state: Mutex::new(State {
                    in_flight: 0,
                    started: false,
                    closed: false,
                }),
                wake: Condvar::new(),
            }),
        }
    }

    /// Marks a call as started and makes sure the epoch is ticking. `None` when the thread cannot be started.
    pub(crate) fn begin(&self) -> Option<Running<'_>> {
        let mut state = self.inner.lock();

        if !state.started {
            let inner = Arc::clone(&self.inner);
            thread::Builder::new()
                .name("pairpane-plugin-epoch".into())
                .spawn(move || tick_loop(&inner))
                .ok()?;
            state.started = true;
        }

        state.in_flight += 1;
        if state.in_flight == 1 {
            self.inner.wake.notify_one();
        }

        Some(Running { inner: &self.inner })
    }
}

impl Drop for Ticker {
    fn drop(&mut self) {
        self.inner.lock().closed = true;
        self.inner.wake.notify_all();
    }
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.inner.lock().in_flight -= 1;
    }
}

fn tick_loop(inner: &Inner) {
    let mut state = inner.lock();

    loop {
        if state.closed {
            return;
        }

        if state.in_flight == 0 {
            state = inner.wake.wait(state).unwrap_or_else(PoisonError::into_inner);
            continue;
        }

        state = inner
            .wake
            .wait_timeout(state, TICK)
            .unwrap_or_else(PoisonError::into_inner)
            .0;
        if !state.closed && state.in_flight > 0 {
            inner.engine.increment_epoch();
        }
    }
}

#[cfg(test)]
mod tests;
