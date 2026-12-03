//! Where a content that the watch found goes (see `watch.rs`): to the outbox, or into a question when it is over the limits;
//! and where the work that takes long (making the PNG of a picture) is done, which is not the clipboard thread.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use pairpane_core::model::ClipKind;
use pairpane_core::view::thumb::Picture;
use pairpane_link::{ClipContent, NodeId};
use tauri::async_runtime::spawn_blocking;

use super::ask::Asks;
use super::codec::{Unencoded, bytes_of, encode_png};
use super::watch::{Hub, MAX_PNG, MAX_TEXT};

/// A piece of work that is done off the clipboard thread.
pub type Task = Box<dyn FnOnce() + Send>;

/// Makes the PNG of a picture.
pub(super) type Encode = dyn Fn(&Picture) -> Result<Vec<u8>, Unencoded> + Send + Sync;

/// Where the work that takes long is done, and how a picture is made a PNG: the app's blocking threads and `encode_png`,
/// other things in the tests.
#[derive(Clone)]
pub struct Work {
    pub(super) run: Arc<dyn Fn(Task) + Send + Sync>,
    pub(super) encode: Arc<Encode>,
}

impl Work {
    #[cfg(test)]
    pub fn new(
        run: impl Fn(Task) + Send + Sync + 'static,
        encode: impl Fn(&Picture) -> Result<Vec<u8>, Unencoded> + Send + Sync + 'static,
    ) -> Self {
        Self {
            run: Arc::new(run),
            encode: Arc::new(encode),
        }
    }
}

impl Default for Work {
    fn default() -> Self {
        Self {
            run: Arc::new(|task| {
                // Nobody waits for it: what it finds goes to the hub.
                drop(spawn_blocking(task));
            }),
            encode: Arc::new(encode_png),
        }
    }
}

/// Where a content that was found goes: to the outbox, or into a question when it is over the limits. Shared with the work
/// that is done off the thread, which is why the generation is here: a content that the watch has moved on from by the time
/// its work is done is dropped (it is neither sent after a newer one, nor asked about when it is not on the clipboard).
pub(super) struct Delivery {
    pub hub: Arc<dyn Hub>,
    pub asks: Arc<Asks>,
    /// Counts up whenever the watch lets go of the content it was about.
    pub generation: AtomicU64,
}

impl Delivery {
    /// The watch moves on: what was started before is out of date. Answers the generation that begins.
    pub fn supersede(&self) -> u64 {
        self.generation.fetch_add(1, Ordering::AcqRel) + 1
    }

    /// What was on the clipboard is not any more: a question about it is closed and what is being made of it is dropped.
    pub fn closed(&self) {
        self.supersede();
        self.asks.clear();
    }

    /// Sends `content` to `targets`, or asks about it when it is over the limits; nothing when `generation` is out of date.
    pub fn hand_over(
        &self,
        content: ClipContent,
        kind: ClipKind,
        fingerprint: u64,
        targets: &[NodeId],
        generation: u64,
    ) {
        if self.generation.load(Ordering::Acquire) != generation {
            return;
        }
        let bytes = bytes_of(&content);

        if bytes > limit(kind) {
            // Asked again whether it is the one on the clipboard, with the questions locked: see `Asks::ask`.
            self.asks.ask(fingerprint, kind, bytes, self.hub.names(targets), || {
                self.generation.load(Ordering::Acquire) == generation
            });

            return;
        }

        self.hub.offer(targets, Arc::new(content));
    }
}

/// The most bytes of a kind of content that are sent without asking.
fn limit(kind: ClipKind) -> u64 {
    match kind {
        ClipKind::Image => MAX_PNG,
        ClipKind::Text | ClipKind::RichText => MAX_TEXT,
    }
}
