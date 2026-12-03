//! Sending the clipboard to a paired device, which devices may send theirs here, and with which the clipboard is kept in
//! step: the calls of [`Link`] for them.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use iroh::EndpointId;

use super::Link;
use super::ctx::lock;
use crate::clip::{self, ClipContent, ClipOrigin, ClipSetting, ClipSink, ClipStore};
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

        clip::send(&self.ctx, *node, content, ClipOrigin::Sent { concealed: false }).await
    }

    /// [`Link::send_clip`] for a content that the user said holds a secret (a password): the other device keeps it out of
    /// any history of clipboards. A device whose Pairpane does not know that is [`Error::NeedsUpdate`] (it is not sent
    /// as an ordinary clipboard, where it could be kept in a history), as it is for a clipboard sent by itself.
    pub async fn send_clip_concealed(&self, node: &EndpointId, content: &ClipContent) -> Result<()> {
        self.open()?;

        clip::send(&self.ctx, *node, content, ClipOrigin::Sent { concealed: true }).await
    }

    /// Sends a change of the clipboard to a device that it is kept in step with, as the other device takes it only when it
    /// keeps its clipboard in step with this one too. Whether it is kept in step here is looked at right before the
    /// device is dialled, so a choice turned off meanwhile is [`Error::ClipSyncOff`] and nothing is sent. Otherwise it is
    /// as [`Link::send_clip`]; a device that does not keep in step is [`Error::ClipNotAccepted`] (it is not taking this
    /// one's clipboard by itself), and one whose Pairpane does not know how is [`Error::NeedsUpdate`].
    pub async fn send_clip_auto(&self, node: &EndpointId, content: &ClipContent) -> Result<()> {
        self.open()?;

        clip::send(&self.ctx, *node, content, ClipOrigin::Synced).await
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
        self.read_clip_setting(node, ClipStore::accepts)
    }

    /// Accepts or turns away the clipboard of the paired device, which takes effect for the next one it sends. This writes
    /// a file, so an async task calls it on a thread meant for blocking work. A device that is not paired is
    /// [`Error::UnknownDevice`], and a file of a newer Pairpane is [`Error::ClipLocked`].
    pub fn set_clip_accept(&self, node: &EndpointId, accept: bool) -> Result<()> {
        self.change_clip_setting(node, |store| store.set_accept(node, accept))
    }

    /// Whether the clipboard is kept in step with the paired device: only when it is taken from it too, and the user chose
    /// it (off until then). A device that is not paired is [`Error::UnknownDevice`]. Like [`Link::clip_accept`], an async
    /// task calls it on a thread meant for blocking work.
    pub fn clip_sync(&self, node: &EndpointId) -> Result<bool> {
        self.read_clip_setting(node, ClipStore::syncs)
    }

    /// Chooses whether the clipboard is kept in step with the paired device. Turning it on takes the clipboard of the
    /// device as well, and turning [`Link::set_clip_accept`] off turns it off. As that one, it writes a file, so an async
    /// task calls it on a thread meant for blocking work, and a device that is not paired is [`Error::UnknownDevice`] and
    /// a file of a newer Pairpane [`Error::ClipLocked`].
    pub fn set_clip_sync(&self, node: &EndpointId, sync: bool) -> Result<()> {
        self.change_clip_setting(node, |store| store.set_sync(node, sync))
    }

    /// The paired devices the clipboard is kept in step with, which a watcher of the clipboard asks to know whether it
    /// has anything to do; an unpaired device is not one. [`Error::Closed`] once the service is shut down. Like
    /// [`Link::clip_accept`], an async task calls it on a thread meant for blocking work.
    pub fn clip_sync_targets(&self) -> Result<Vec<EndpointId>> {
        self.open()?;

        Ok(self.ctx.clip.sync_targets(&self.ctx))
    }

    /// What the clipboard settings say of the paired device (`read` is asked under the lock of the settings, which a
    /// write waits on); [`Error::UnknownDevice`] when it is not paired.
    fn read_clip_setting<T>(&self, node: &EndpointId, read: impl FnOnce(&ClipStore, &EndpointId) -> T) -> Result<T> {
        self.open()?;
        let store = lock(&self.ctx.clip.store);
        if !self.ctx.is_paired(node) {
            return Err(Error::UnknownDevice);
        }

        Ok(read(&store, node))
    }

    /// Changes the clipboard settings of the paired device, which writes a file.
    fn change_clip_setting(
        &self,
        node: &EndpointId,
        change: impl FnOnce(&mut ClipStore) -> Result<ClipSetting>,
    ) -> Result<()> {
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

        change(&mut store)?;
        Ok(())
    }
}

#[cfg(test)]
#[path = "../link_clip_sync_tests.rs"]
mod sync_tests;
