//! Sending what the watch found to the devices it is kept in step with, without ever waiting for one: the clipboard thread
//! hands a change over and goes on. Each device has a lane of its own: one send in flight, and one waiting behind it, which
//! a newer change replaces (only the newest is worth sending), so a device that is slow never has a pile of clipboards
//! waiting for it, and one that is away does not hold up the others.
//!
//! What a failure means for the lane (a change that finds the lane held is dropped, not queued):
//!
//! - the device runs a Pairpane that cannot take it ([`Error::NeedsUpdate`]): held until the app restarts, and logged once;
//! - the device does not take it (it turned this computer off, or does not have it paired): held for [`Delays::refused`],
//!   or until the user changes the choice here ([`Outbox::reset`]);
//! - the device cannot be reached: held for [`Delays::unreachable`];
//! - the device is busy with a clipboard: one more try after [`Delays::busy`];
//! - the choice was turned off here meanwhile ([`Error::ClipSyncOff`]): the change and what waits are dropped.
//!
//! Nothing of a clipboard is logged, nor the name of a device.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use pairpane_link::{ClipContent, Error, Link, NodeId};
use tauri::async_runtime::spawn;

/// What sending a clipboard to a device is, so the outbox is tried without a network.
pub type Sending<'a> = Pin<Box<dyn Future<Output = Result<(), Error>> + Send + 'a>>;

/// Where a change is sent: the link, for the app.
pub trait Transport: Send + Sync {
    fn send(&self, node: NodeId, content: Arc<ClipContent>) -> Sending<'_>;
}

/// The device link, which a clipboard that is kept in step is sent over by `Link::send_clip_auto`.
pub struct LinkTransport(pub Weak<Link>);

impl Transport for LinkTransport {
    fn send(&self, node: NodeId, content: Arc<ClipContent>) -> Sending<'_> {
        Box::pin(async move {
            let Some(link) = self.0.upgrade() else {
                return Err(Error::Closed);
            };

            link.send_clip_auto(&node, &content).await
        })
    }
}

/// How long a lane waits after each failure.
#[derive(Debug, Clone, Copy)]
pub struct Delays {
    /// Before the one more try at a device that was busy.
    pub busy: Duration,
    /// A device that could not be reached.
    pub unreachable: Duration,
    /// A device that does not take the clipboard of this computer.
    pub refused: Duration,
}

impl Default for Delays {
    fn default() -> Self {
        Self {
            busy: Duration::from_secs(2),
            unreachable: Duration::from_secs(30),
            refused: Duration::from_secs(10 * 60),
        }
    }
}

/// Whether a lane takes changes.
#[derive(Default, Clone, Copy)]
enum Hold {
    #[default]
    Open,
    Until(Instant),
    /// Until the app restarts.
    Forever,
}

impl Hold {
    fn is_held(&mut self) -> bool {
        match *self {
            Self::Open => false,
            Self::Forever => true,
            Self::Until(end) if Instant::now() < end => true,
            Self::Until(_) => {
                *self = Self::Open;

                false
            }
        }
    }

    /// The hold of a wait ends; one that lasts until the app restarts does not.
    fn lift(&mut self) {
        if matches!(self, Self::Until(_)) {
            *self = Self::Open;
        }
    }

    fn lift_all(&mut self) {
        *self = Self::Open;
    }
}

#[derive(Default)]
struct Lane {
    running: bool,
    queued: Option<Arc<ClipContent>>,
    hold: Hold,
}

/// The lanes, one per device.
#[derive(Default)]
pub struct Outbox {
    lanes: Mutex<HashMap<NodeId, Lane>>,
    delays: Delays,
}

impl Outbox {
    /// An outbox that waits as `delays` say.
    #[cfg(test)]
    pub fn with_delays(delays: Delays) -> Self {
        Self {
            lanes: Mutex::default(),
            delays,
        }
    }

    fn lanes(&self) -> MutexGuard<'_, HashMap<NodeId, Lane>> {
        self.lanes.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Sends `content` to `node` over `via`, after what is in flight to it, unless a newer change comes first. Answers at
    /// once.
    pub fn offer(self: &Arc<Self>, via: &Arc<dyn Transport>, node: NodeId, content: Arc<ClipContent>) {
        let start = {
            let mut lanes = self.lanes();
            let lane = lanes.entry(node).or_default();
            if lane.hold.is_held() {
                tracing::debug!("a clipboard was not sent to a device that is held back");

                return;
            }

            lane.queued = Some(content);

            !std::mem::replace(&mut lane.running, true)
        };

        if start {
            spawn(Arc::clone(self).run(Arc::clone(via), node));
        }
    }

    /// Lets changes go to `node` again after a wait (the device did not take them, or could not be reached): the user
    /// changed the choice here. A device that has to update its Pairpane stays held, as nothing here changes that.
    pub fn reset(&self, node: &NodeId) {
        if let Some(lane) = self.lanes().get_mut(node) {
            lane.hold.lift();
        }
    }

    /// Lets changes go to every device: the link started anew.
    pub fn reset_all(&self) {
        for lane in self.lanes().values_mut() {
            lane.hold.lift_all();
        }
    }

    /// The newest change waiting for the lane, or the end of the lane's run.
    fn next(&self, node: &NodeId) -> Option<Arc<ClipContent>> {
        let mut lanes = self.lanes();
        let lane = lanes.get_mut(node)?;
        let next = lane.queued.take();
        lane.running = next.is_some();

        next
    }

    fn hold(&self, node: &NodeId, hold: Hold) {
        if let Some(lane) = self.lanes().get_mut(node) {
            lane.hold = hold;
            lane.queued = None;
        }
    }

    /// Sends what is queued for the lane, one at a time, until nothing is.
    async fn run(self: Arc<Self>, via: Arc<dyn Transport>, node: NodeId) {
        while let Some(content) = self.next(&node) {
            let mut sent = via.send(node, content).await;

            // A device that was busy is tried once more, with what is newest by then.
            if matches!(sent, Err(Error::Busy)) {
                tokio::time::sleep(self.delays.busy).await;
                let Some(content) = self.next(&node) else {
                    continue;
                };
                sent = via.send(node, content).await;
            }

            if let Err(error) = sent {
                self.failed(&node, &error);
            }
        }
    }

    fn failed(&self, node: &NodeId, error: &Error) {
        let after = |wait: Duration| Hold::Until(Instant::now() + wait);

        match error {
            Error::NeedsUpdate => {
                tracing::info!("a device keeps its clipboard in step only after its Pairpane is updated");
                self.hold(node, Hold::Forever);
            }
            Error::ClipNotAccepted | Error::NotPairedThere => self.hold(node, after(self.delays.refused)),
            Error::Unreachable(_) | Error::PairingTimedOut => self.hold(node, after(self.delays.unreachable)),
            Error::ClipSyncOff => {
                if let Some(lane) = self.lanes().get_mut(node) {
                    lane.queued = None;
                }
            }
            _ => tracing::debug!("a clipboard was not sent to a device"),
        }
    }
}
