//! Blocking work for answering a device, with a limit on how much of it one device has under way and on how long an
//! answer waits for it.
//!
//! A call that reads the disk may never return (a share on a network drive that has gone away), and a thread of the
//! runtime that is stuck in it cannot be stopped. So a device may have [`MAX_BLOCKING_PER_DEVICE`] of these calls at once,
//! each with a slot that goes back only when the call returns, not when the answer is given up; the one that asks for more
//! is told `busy` at once, and no thread is started for it. An answer waits at most [`BLOCKING_WAIT`] for its call.

use std::sync::Arc;
use std::time::Duration;

use iroh::EndpointId;
use tokio::time::timeout;

use super::proto::WireError;
use super::slots::SlotGuard;
use crate::link::ctx::Ctx;

/// The most blocking calls one device has under way at once, over all its connections.
pub(crate) const MAX_BLOCKING_PER_DEVICE: usize = 8;

/// How long an answer waits for a blocking call.
const BLOCKING_WAIT: Duration = super::serve::WRITE_STALL;

/// A place for one blocking call of `node`: `busy` when it has [`MAX_BLOCKING_PER_DEVICE`] under way.
pub(super) fn take(ctx: &Ctx, node: &EndpointId) -> Result<SlotGuard, WireError> {
    ctx.blocking_ops.take(*node).ok_or(WireError::Busy)
}

/// Runs `work` on a thread meant for blocking work, which holds the place `held` until it returns (or panics).
pub(super) fn spawn<T: Send + 'static>(
    held: SlotGuard,
    work: impl FnOnce() -> T + Send + 'static,
) -> tokio::task::JoinHandle<T> {
    tokio::task::spawn_blocking(move || {
        let _held = held;

        work()
    })
}

/// Runs `work` for the answer to `node`, and waits for it at most [`BLOCKING_WAIT`]. `busy` when `node` has no place for
/// it, or when it did not return in time (its place stays taken until it does).
pub(super) async fn run<T: Send + 'static>(
    ctx: &Arc<Ctx>,
    node: &EndpointId,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, WireError> {
    let held = take(ctx, node)?;

    run_in(ctx, held, work).await
}

/// [`run`] in a place that is already held: it is given back when `work` returns, and `work` always runs, whatever it
/// holds (a request that must not leave it undone, such as the removal of a file, is given its place first).
pub(super) async fn run_in<T: Send + 'static>(
    ctx: &Arc<Ctx>,
    held: SlotGuard,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, WireError> {
    let call = spawn(held, work);

    match timeout(wait(ctx), call).await {
        Ok(Ok(done)) => Ok(done),
        Ok(Err(_)) => Err(WireError::Other),
        Err(_) => Err(WireError::Busy),
    }
}

/// Runs `work`, a look at what is in memory that touches no disk and opens no folder (the device list and the sharing file
/// are locked, and a write of them holds the lock), on a thread meant for blocking work that is not counted among the calls
/// of `node`: a device that has all its places taken is not told `busy` for it. `busy` when it did not return in time.
pub(super) async fn quick<T: Send + 'static>(
    ctx: &Arc<Ctx>,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, WireError> {
    match timeout(wait(ctx), tokio::task::spawn_blocking(work)).await {
        Ok(Ok(done)) => Ok(done),
        Ok(Err(_)) => Err(WireError::Other),
        Err(_) => Err(WireError::Busy),
    }
}

/// [`run`] for work on the files of a root, which a test can hold up (a disk that hangs).
pub(super) async fn files<T: Send + 'static>(
    ctx: &Arc<Ctx>,
    node: &EndpointId,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, WireError> {
    let held = take(ctx, node)?;

    files_in(ctx, held, work).await
}

/// [`files`] in a place that is already held (see [`run_in`]).
pub(super) async fn files_in<T: Send + 'static>(
    ctx: &Arc<Ctx>,
    held: SlotGuard,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, WireError> {
    #[cfg(test)]
    let hang = Arc::clone(&ctx.hooks.hang_files);

    run_in(ctx, held, move || {
        #[cfg(test)]
        hold(&hang);

        work()
    })
    .await
}

#[cfg(not(test))]
pub(super) fn wait(_ctx: &Ctx) -> Duration {
    BLOCKING_WAIT
}

/// The wait that a test shortens.
#[cfg(test)]
pub(super) fn wait(ctx: &Ctx) -> Duration {
    use std::sync::atomic::Ordering;

    match ctx.hooks.blocking_wait_ms.load(Ordering::Relaxed) {
        0 => BLOCKING_WAIT,
        millis => Duration::from_millis(millis),
    }
}

/// Holds a call back while a test says the disk hangs (and for a minute at most, so a test that failed does not hold the
/// process). It does not give up when the answer does: a call stuck in the system cannot be stopped.
#[cfg(test)]
pub(super) fn hold(hang: &std::sync::atomic::AtomicBool) {
    let started = std::time::Instant::now();

    while hang.load(std::sync::atomic::Ordering::Relaxed) && started.elapsed() < Duration::from_secs(60) {
        std::thread::sleep(Duration::from_millis(10));
    }
}
