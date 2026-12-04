//! One bounded call into a plugin: a fresh store and instance, a memory budget, a deadline and a cancel flag.
//!
//! Every call gets its own store, so nothing a plugin leaves behind (memory, globals) reaches the next call or the next
//! file. The ways a call can be stopped are decided from this module's own flags, never from the text of the error
//! Wasmtime returns: a plugin or a Wasmtime message must not decide what the app says.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use wasmtime::{ResourceLimiter, Store, StoreContextMut, UpdateDeadline};

use crate::bindings::{Column, ColumnPre};
use crate::engine::Shared;
use crate::error::Stop;

/// The most elements any table of a plugin may have.
const TABLE_ELEMENTS: usize = 10_000;
/// The most instances, memories and tables one plugin may create (a component of one module needs one of each).
const MAX_INSTANCES: usize = 8;
const MAX_MEMORIES: usize = 4;
const MAX_TABLES: usize = 8;
/// The most bytes a plugin may hand to the host in one call, which bounds what the host copies out of its memory. More
/// than any value, sort text or description may use, so a refusal for length still comes from `validate`.
const HOSTCALL_FUEL: usize = 4 * 1024 * 1024;

/// The memory and table budget of one store; remembers that it was exceeded.
struct Budget {
    memory_left: usize,
    exceeded: bool,
}

impl ResourceLimiter for Budget {
    fn memory_growing(&mut self, current: usize, desired: usize, _maximum: Option<usize>) -> wasmtime::Result<bool> {
        let extra = desired.saturating_sub(current);
        if extra > self.memory_left {
            self.exceeded = true;
            return Ok(false);
        }

        self.memory_left -= extra;
        Ok(true)
    }

    fn table_growing(&mut self, _current: usize, desired: usize, _maximum: Option<usize>) -> wasmtime::Result<bool> {
        if desired > TABLE_ELEMENTS {
            self.exceeded = true;
            return Ok(false);
        }

        Ok(true)
    }

    fn instances(&self) -> usize {
        MAX_INSTANCES
    }

    fn memories(&self) -> usize {
        MAX_MEMORIES
    }

    fn tables(&self) -> usize {
        MAX_TABLES
    }
}

/// What the store carries for one call.
pub(crate) struct CallState {
    budget: Budget,
    cancel: Arc<AtomicBool>,
    deadline: Instant,
    timed_out: bool,
    cancelled: bool,
}

/// Runs `call` on a fresh instance of `pre` with at most `memory` bytes and `time` to finish. `cancel` is checked at every
/// epoch tick, so a cancel stops a running plugin within about 10 ms.
pub(crate) fn invoke<R>(
    shared: &Shared,
    pre: &ColumnPre<CallState>,
    time: Duration,
    memory: usize,
    cancel: &Arc<AtomicBool>,
    call: impl FnOnce(&Column, &mut Store<CallState>) -> wasmtime::Result<R>,
) -> Result<R, Stop> {
    let _running = shared.ticker.begin().ok_or(Stop::Failed)?;

    let mut store = Store::new(
        shared.engine(),
        CallState {
            budget: Budget {
                memory_left: memory,
                exceeded: false,
            },
            cancel: Arc::clone(cancel),
            deadline: Instant::now() + time,
            timed_out: false,
            cancelled: false,
        },
    );
    store.limiter(|state| &mut state.budget);
    store.set_hostcall_fuel(HOSTCALL_FUEL);
    store.set_epoch_deadline(1);
    store.epoch_deadline_callback(on_tick);

    let outcome = pre.instantiate(&mut store).and_then(|column| call(&column, &mut store));

    match outcome {
        Ok(value) => Ok(value),
        Err(_) => Err(why_stopped(store.data())),
    }
}

/// Called at each epoch tick while the plugin runs: stop it when the caller cancelled or its time is up.
fn on_tick(mut context: StoreContextMut<'_, CallState>) -> wasmtime::Result<UpdateDeadline> {
    let state = context.data_mut();

    if state.cancel.load(Ordering::Relaxed) {
        state.cancelled = true;
        return Ok(UpdateDeadline::Interrupt);
    }

    if Instant::now() >= state.deadline {
        state.timed_out = true;
        return Ok(UpdateDeadline::Interrupt);
    }

    Ok(UpdateDeadline::Continue(1))
}

/// Why a call that returned an error ended, from the flags this module set. An error with no flag is a trap of the
/// plugin's own (or a refused instance), which is `Failed`.
fn why_stopped(state: &CallState) -> Stop {
    if state.cancelled {
        Stop::Cancelled
    } else if state.timed_out {
        Stop::TimedOut
    } else if state.budget.exceeded {
        Stop::OutOfMemory
    } else {
        Stop::Failed
    }
}
