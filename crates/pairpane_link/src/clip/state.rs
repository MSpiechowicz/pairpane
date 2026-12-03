//! What the clipboard protocol keeps in the running service: who is accepted, how many are being received, where a
//! received clipboard goes, and the time limits (which tests shorten).

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use iroh::EndpointId;
use tokio::sync::Semaphore;

use super::{ClipOrigin, ClipSink, ClipStore};
use crate::error::Result;
use crate::files::Slots;
use crate::link::ctx::{Ctx, lock};

/// The most clipboards one device may be sending at once.
const PER_DEVICE: usize = 1;

/// The most clipboards received at once from all devices together: with the largest of them 32 MiB (formatted text and its
/// plain text) or 64 MiB (a picture) held, that bounds the memory of what is received to 128 MiB. A sink that decodes a
/// picture holds more while it works: the app's holds at most two decoded pictures of 256 MiB each, the one that is being
/// written (which goes on after the link has stopped waiting for it) and the one of the call that waits for its turn,
/// so at most about 640 MiB in all (not counting the helper process that decodes). The device's place and one among the
/// two are kept until the sink's call returns, and the call returns having let go of what it holds that was not taken
/// by the write.
const AT_ONCE: usize = 2;

/// How long the receiver waits for the next frame of the content.
pub(super) const FRAME_WAIT: Duration = Duration::from_secs(30);

/// How long the content as a whole may take.
pub(super) const TOTAL_WAIT: Duration = Duration::from_secs(120);

/// How long the sink may take to make the content the clipboard. A picture is decoded in a helper process first, which
/// can take most of it.
pub(super) const SINK_WAIT: Duration = Duration::from_secs(45);

/// What the tests change in how long this device waits.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct Hooks {
    /// How many milliseconds the next frame is waited for, instead of the usual limit; 0 for the usual.
    pub frame_ms: std::sync::atomic::AtomicU64,
    /// How many milliseconds the content as a whole may take, instead of the usual limit; 0 for the usual.
    pub total_ms: std::sync::atomic::AtomicU64,
    /// How many milliseconds the sink is waited for, instead of the usual limit; 0 for the usual.
    pub sink_ms: std::sync::atomic::AtomicU64,
}

/// The clipboard side of the service.
pub(crate) struct ClipState {
    /// Who is accepted and who is kept in step. Taken before the device list when both are held.
    pub(crate) store: Mutex<ClipStore>,
    /// The clipboards each device is sending now.
    pub(crate) slots: Slots,
    /// The clipboards being received now, from all devices.
    pub(crate) global: Arc<Semaphore>,
    sink: Mutex<Option<Arc<dyn ClipSink>>>,
    #[cfg(test)]
    pub(crate) hooks: Hooks,
}

impl ClipState {
    /// Opens the settings kept in the folder `dir`; there is no sink until the app sets one.
    pub(crate) fn open(dir: &Path) -> Result<Self> {
        Ok(Self {
            store: Mutex::new(ClipStore::open(dir)?),
            slots: Slots::with_limit(PER_DEVICE),
            global: Arc::new(Semaphore::new(AT_ONCE)),
            sink: Mutex::new(None),
            #[cfg(test)]
            hooks: Hooks::default(),
        })
    }

    pub(crate) fn set_sink(&self, sink: Arc<dyn ClipSink>) {
        *lock(&self.sink) = Some(sink);
    }

    pub(super) fn sink(&self) -> Option<Arc<dyn ClipSink>> {
        lock(&self.sink).clone()
    }

    /// The name of the device when it is paired and may send this computer a clipboard in the way `origin` says, else
    /// `None`: a device that is accepted may send one on request, and an automatic one only when the clipboard is kept
    /// in step with it too. Takes the locks of the settings and of the device list, which a write waits on, so a task of
    /// the runtime calls it on a thread meant for blocking work.
    pub(super) fn allows(&self, ctx: &Ctx, node: &EndpointId, origin: ClipOrigin) -> Option<String> {
        let store = lock(&self.store);
        let taken = match origin {
            ClipOrigin::Synced => store.syncs(node),
            ClipOrigin::Sent { .. } => store.accepts(node),
        };
        if !taken {
            return None;
        }

        ctx.devices().get(node).map(|device| device.name.clone())
    }

    /// Whether the clipboard is kept in step with the device, which is paired. Same locks as [`Self::allows`], so the same
    /// care.
    pub(super) fn syncs(&self, ctx: &Ctx, node: &EndpointId) -> bool {
        let store = lock(&self.store);

        store.syncs(node) && ctx.is_paired(node)
    }

    /// The paired devices the clipboard is kept in step with. Same locks as [`Self::allows`], so the same care.
    pub(crate) fn sync_targets(&self, ctx: &Ctx) -> Vec<EndpointId> {
        let store = lock(&self.store);

        store.synced().into_iter().filter(|node| ctx.is_paired(node)).collect()
    }

    /// How long the next frame of the content is waited for.
    pub(super) fn frame_wait(&self) -> Duration {
        #[cfg(test)]
        if let Some(wait) = shortened(&self.hooks.frame_ms) {
            return wait;
        }

        FRAME_WAIT
    }

    /// How long the content as a whole may take.
    pub(super) fn total_wait(&self) -> Duration {
        #[cfg(test)]
        if let Some(wait) = shortened(&self.hooks.total_ms) {
            return wait;
        }

        TOTAL_WAIT
    }

    /// How long the sink is waited for.
    pub(super) fn sink_wait(&self) -> Duration {
        #[cfg(test)]
        if let Some(wait) = shortened(&self.hooks.sink_ms) {
            return wait;
        }

        SINK_WAIT
    }
}

/// The limit a test set, `None` when it set none.
#[cfg(test)]
fn shortened(millis: &std::sync::atomic::AtomicU64) -> Option<Duration> {
    match millis.load(std::sync::atomic::Ordering::Relaxed) {
        0 => None,
        millis => Some(Duration::from_millis(millis)),
    }
}
