//! How many of a thing one paired device may have at once, counted by the device's id, which a connection proves by its
//! handshake: its connections of the files protocol, so a device cannot hold every connection slot of the service (see
//! [`MAX_CONNECTIONS`](crate::link::MAX_CONNECTIONS)) by connecting from many addresses, and the blocking calls that
//! answering it has under way, so it cannot fill the threads of the runtime with calls that do not return.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use iroh::EndpointId;

use crate::link::ctx::lock;

/// The most connections of the files protocol one device has at once. A site of the other device keeps one, and makes a
/// new one when the old is lost, so two leave room for that.
pub(crate) const MAX_PER_DEVICE: usize = 2;

/// The devices that have something counted, and how many of it, with the most each may have.
pub struct Slots {
    counts: Arc<Mutex<HashMap<EndpointId, usize>>>,
    limit: usize,
}

impl Default for Slots {
    fn default() -> Self {
        Self::with_limit(MAX_PER_DEVICE)
    }
}

/// One slot counted against its device; the count goes down when it is dropped.
pub(crate) struct SlotGuard {
    slots: Arc<Mutex<HashMap<EndpointId, usize>>>,
    node: EndpointId,
}

impl Slots {
    /// Slots of which a device may have `limit` at once.
    pub(crate) fn with_limit(limit: usize) -> Self {
        Self {
            counts: Arc::default(),
            limit,
        }
    }

    /// Counts one of `node`, or `None` when it already has as many as it may.
    pub(crate) fn take(&self, node: EndpointId) -> Option<SlotGuard> {
        let mut counts = lock(&self.counts);
        let count = counts.entry(node).or_insert(0);
        if *count >= self.limit {
            return None;
        }
        *count += 1;

        Some(SlotGuard {
            slots: Arc::clone(&self.counts),
            node,
        })
    }

    /// How many `node` has now.
    #[cfg(test)]
    pub(crate) fn held(&self, node: &EndpointId) -> usize {
        lock(&self.counts).get(node).copied().unwrap_or(0)
    }
}

impl Drop for SlotGuard {
    fn drop(&mut self) {
        let mut counts = lock(&self.slots);
        if let Some(count) = counts.get_mut(&self.node) {
            *count -= 1;
            if *count == 0 {
                counts.remove(&self.node);
            }
        }
    }
}
