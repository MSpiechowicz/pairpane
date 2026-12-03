//! Sending the clipboard to a paired device, and which devices may send theirs here: the calls of [`Link`] for them.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use iroh::EndpointId;

use super::Link;
use super::ctx::lock;
use crate::clip::{self, ClipContent, ClipSink};
use crate::error::{Error, Result};

impl Link {
    /// Sends the clipboard `content` to the paired device `node`. It is one connection of its own, and it ends when the
    /// device has made the content its clipboard or said why not, within two minutes. A device that is not paired is
    /// [`Error::UnknownDevice`], a clipboard of nothing is [`Error::ClipRejected`] and one above 16 MiB of text or 64 MiB
    /// of picture is [`Error::ClipTooLarge`], all without a connection being tried. Then it is what the other device
    /// answered: [`Error::ClipNotAccepted`] (the user turned it off there), [`Error::NeedsUpdate`] (its Pairpane does not
    /// receive a clipboard), [`Error::NotPairedThere`], [`Error::Busy`] (it is receiving one already),
    /// [`Error::ClipRejected`] (it could not use it) or [`Error::Unreachable`].
    pub async fn send_clip(&self, node: &EndpointId, content: &ClipContent) -> Result<()> {
        self.open()?;

        clip::send(&self.ctx, *node, content).await
    }

    /// Sets where a clipboard that a paired device sends goes: the sink is called on a thread meant for blocking work.
    /// Until one is set, a device that sends is told this one cannot take it. A second call replaces the first.
    pub fn set_clip_sink(&self, sink: Arc<dyn ClipSink>) -> Result<()> {
        self.open()?;
        self.ctx.clip.set_sink(sink);

        Ok(())
    }

    /// Whether the clipboard of the paired device is accepted: it is until the user turns it off (and not at all while
    /// the clipboard file is of a newer Pairpane, or after a damaged one, until the user turns it on). A device that is not
    /// paired is [`Error::UnknownDevice`]. Reads a file's state under a lock a write waits on, so an async task calls it
    /// on a thread meant for blocking work.
    pub fn clip_accept(&self, node: &EndpointId) -> Result<bool> {
        self.open()?;
        let store = lock(&self.ctx.clip.store);
        if !self.ctx.is_paired(node) {
            return Err(Error::UnknownDevice);
        }

        Ok(store.accepts(node))
    }

    /// Accepts or turns away the clipboard of the paired device, which takes effect for the next one it sends. This writes
    /// a file, so an async task calls it on a thread meant for blocking work. A device that is not paired is
    /// [`Error::UnknownDevice`], and a file of a newer Pairpane is [`Error::ClipLocked`].
    pub fn set_clip_accept(&self, node: &EndpointId, accept: bool) -> Result<()> {
        self.open()?;

        // The service being shut down is checked under the lock, which shutdown takes once more before it lets go of the
        // folder, so nothing is written after that (as in `Ctx::writer`).
        let mut store = lock(&self.ctx.clip.store);
        if self.ctx.closed.load(Ordering::Acquire) {
            return Err(Error::Closed);
        }
        if !self.ctx.is_paired(node) {
            return Err(Error::UnknownDevice);
        }

        store.set_accept(node, accept)?;
        Ok(())
    }
}
