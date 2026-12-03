//! Keeping the clipboard in step with the devices that have it turned on for this computer: the watch looks at the clipboard
//! of this computer on the clipboard thread (see `thread.rs`: a tick runs between jobs and takes no place in the queue),
//! and hands each change to the outbox (see `outbox.rs`), which sends it. Nothing here touches the network.
//!
//! A tick asks, in this order, and stops at the first answer that says there is nothing to do:
//!
//! 1. Which devices it is kept in step with. None (the choice was turned off, the device unpaired, or the link ended): the
//!    watch ends, and the system's clipboard is not asked anything while none is. The clipboard is opened only after this.
//!    (This is a look in what the link holds in memory, two short locks, and is made at every tick on purpose, not kept: a
//!    device that was turned off stops the reads within a tick.) The choice being made again here ([`Watch::rebased_by`]:
//!    off and on again between two ticks is not seen as a change of the devices) starts the watch over, so what was copied
//!    while it was off is not sent.
//! 2. The change number of the clipboard, where the system has one ([`Backend::probe`]). The same number as last time, or
//!    the number of what this computer wrote itself (see `echo.rs`), is no change, and nothing else is asked.
//! 3. Whether the content is marked as a secret ([`Backend::concealed`]). A content that is marked, or whose marks could
//!    not be read, is not read at all and not sent (and its number is remembered, so it is not asked again). The marks are
//!    asked before the content is read.
//! 4. The content ([`read::take`]; files are not synced). It is fingerprinted, and what it was found by is asked again: with
//!    a change number, the number (a change meanwhile discards what was read: the content and the marks may not belong
//!    together); with none (the content is found by hashing it), the marks again, and that what was read is the content that
//!    was hashed. A password copied between the marks and the read is thus never sent. A content that does not hold up is
//!    discarded, and the next tick looks again.
//! 5. A content that is the one sent last, or one that this computer wrote lately, is not sent. A content over the limits
//!    ([`MAX_TEXT`], [`MAX_PNG`]) is asked about once (see `ask.rs`); any other is handed to the outbox. A picture is made a
//!    PNG off the clipboard thread (it takes long, and the thread writes what devices send, which waits for it only so long):
//!    the size that is compared with the limit is the PNG's, and a picture that was superseded meanwhile is dropped.
//!
//! What is on the clipboard when the watch starts is only remembered: it is not sent, and not read when the system has a
//! change number. A system with none (Wayland) has the text hashed at every tick (after the marks are asked), and a picture
//! (when there is no text) is found by hashing the bytes of its PNG at the most every few seconds, never decoded. Both are
//! read raw and capped, within a deadline (see `hints/wayland.rs`): a content that is over the cap is not read whole, and
//! is not synced, not even asked about (a picture that is over [`MAX_PNG`] would have to be decoded to be asked about, which
//! is the very thing that is avoided). X11 with an owner that does not tell its time hashes the text the same way (asked of the
//! owner, capped, a text given in pieces is over) but has no way to find a picture: pictures are not synced there; Windows
//! without a sequence number has the text read whole by the library.
//!
//! Hashing a large text is a read of all of it, which is not done every second: a text over [`BIG_TEXT`] is looked at again
//! only every [`Pace::big_text_every`] (the marks are still asked at every tick). The longest that a change of the clipboard
//! is then not seen is that time (5 seconds) and a tick; a text under it is seen within a tick. Formatted text with no
//! text beside it (found by hashing the bytes of its HTML, asked at the same pace as a picture) is synced on Wayland. A
//! clipboard that holds nothing that can be hashed is remembered as nothing and not read by the library, so what a system
//! with no way to find it holds (a picture, or formatted text alone, on X11) is not read again at every look.
//!
//! A failure of the clipboard is retried, with the wait between tries doubling up to a ceiling and starting over after a
//! success. Nothing of the content is logged.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use pairpane_core::model::ClipKind;
use pairpane_link::{ClipContent, NodeId};

use super::ask::Asks;
use super::backend::{Backend, Failure, Keyed};
use super::codec::content_of;
use super::deliver::Delivery;
use super::echo::{self, Echo};
use super::read::{self, Taken, Untaken};
use super::thread::{Open, Step, Watching};

pub use super::deliver::Work;

/// The most bytes of text and formatted text that are sent without asking.
pub const MAX_TEXT: u64 = 1024 * 1024;

/// The most bytes of a PNG that are sent without asking.
pub const MAX_PNG: u64 = 8 * 1024 * 1024;

/// The key of a clipboard that has nothing that is hashed (no text, no picture, no formatted text), for the system that has no
/// change number.
const NOTHING: u64 = 0;

/// A text over this many bytes is not read at every tick, on a system with no change number (see [`Pace::big_text_every`]).
pub const BIG_TEXT: u64 = 256 * 1024;

/// What the watch needs of the app: the devices to keep in step, their names, and where a change goes.
pub trait Hub: Send + Sync {
    /// The devices the clipboard is kept in step with; `None` when the link is gone.
    fn targets(&self) -> Option<Vec<NodeId>>;

    /// The names of `targets`, as the user knows them.
    fn names(&self, targets: &[NodeId]) -> Vec<String>;

    /// A change of the clipboard that goes to `targets`.
    fn offer(&self, targets: &[NodeId], content: Arc<ClipContent>);
}

/// How often the watch looks.
#[derive(Debug, Clone, Copy)]
pub struct Pace {
    /// Between two ticks.
    pub every: Duration,
    /// The longest wait after failures.
    pub ceiling: Duration,
    /// Between two looks for a picture or for formatted text alone, on a system with no change number.
    pub picture_every: Duration,
    /// Between two reads of a text over [`BIG_TEXT`], on a system with no change number: the most that a change of the
    /// clipboard is then not seen for (a text under it is read at every tick).
    pub big_text_every: Duration,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            every: Duration::from_secs(1),
            ceiling: Duration::from_secs(30),
            picture_every: Duration::from_secs(5),
            big_text_every: Duration::from_secs(5),
        }
    }
}

/// What the first questions of a tick found.
enum Found {
    /// Nothing changed.
    Same,
    /// The content is marked as a secret, or marks that could not be read.
    Hidden,
    /// The content changed; `key` names the change, and `basis` what it is the key of.
    Changed { key: u64, basis: Basis },
}

/// What a change was found by.
#[derive(Clone, Copy)]
enum Basis {
    /// The system's change number.
    Number,
    /// A hash of the text.
    Text,
    /// A hash of the bytes of the PNG of a picture.
    Picture,
    /// A hash of the bytes of formatted text that has no text beside it.
    Html,
}

/// The watch of the clipboard of this computer.
pub struct Watch {
    hub: Arc<dyn Hub>,
    delivery: Arc<Delivery>,
    echo: Arc<Echo>,
    work: Work,
    pace: Pace,
    /// Counts up when the choice of the devices is made again; what it was at the last tick is `epoch`.
    rebase: Option<Arc<AtomicU64>>,
    epoch: u64,
    /// Whether the clipboard of the start was looked at: it is remembered and not sent.
    started: bool,
    /// The number or hash of the last change that was dealt with.
    seen: Option<u64>,
    /// The fingerprint of the last content that was dealt with (sent, or a content that this computer wrote itself).
    last: Option<u64>,
    failures: u32,
    /// Before this a picture is not looked for (no change number).
    picture_after: Option<Instant>,
    /// Before this a text that was large is not read again (no change number).
    text_after: Option<Instant>,
}

impl Watch {
    pub fn new(hub: Arc<dyn Hub>, asks: Arc<Asks>, echo: Arc<Echo>) -> Self {
        Self {
            delivery: Arc::new(Delivery {
                hub: Arc::clone(&hub),
                asks,
                generation: AtomicU64::new(0),
            }),
            hub,
            echo,
            work: Work::default(),
            pace: Pace::default(),
            rebase: None,
            epoch: 0,
            started: false,
            seen: None,
            last: None,
            failures: 0,
            picture_after: None,
            text_after: None,
        }
    }

    /// The same watch, looking at another pace.
    pub fn paced(mut self, pace: Pace) -> Self {
        self.pace = pace;

        self
    }

    /// The same watch, doing its long work as `work` says.
    #[cfg(test)]
    pub fn working(mut self, work: Work) -> Self {
        self.work = work;

        self
    }

    /// The same watch, starting over (as a watch that has just started does: the clipboard of that moment is only remembered)
    /// whenever `rebase` counts up: the user chose again which devices the clipboard is kept in step with, so what was copied
    /// before is not sent to the ones that were turned on, even when the choice was off and on again between two ticks.
    pub fn rebased_by(mut self, rebase: Arc<AtomicU64>) -> Self {
        self.epoch = rebase.load(Ordering::Acquire);
        self.rebase = Some(rebase);

        self
    }

    /// What was remembered of the clipboard is forgotten: the clipboard of the moment it is looked at again is only
    /// remembered, not sent, and a question about the one before is closed.
    fn forget(&mut self) {
        self.delivery.closed();
        (self.started, self.seen, self.last) = (false, None, None);
        (self.picture_after, self.text_after) = (None, None);
    }

    /// The watch ends: what it remembered does not carry over to the next time it starts.
    fn end(&mut self) {
        self.forget();
        self.failures = 0;
    }

    /// Starts over when the choice of the devices was made again since the last tick.
    fn rebase_if_chosen(&mut self) {
        let Some(rebase) = &self.rebase else {
            return;
        };

        let now = rebase.load(Ordering::Acquire);
        if now != self.epoch {
            self.epoch = now;
            self.forget();
        }
    }

    /// How long to wait after the failures so far: the pace, doubled with each, up to the ceiling.
    fn backoff(&self) -> Duration {
        let doublings = self.failures.saturating_sub(1).min(16);

        self.pace.every.saturating_mul(1 << doublings).min(self.pace.ceiling)
    }

    fn changed(&mut self, backend: &mut dyn Backend) -> Result<Found, Failure> {
        let Some(token) = backend.probe()? else {
            return self.changed_unnumbered(backend);
        };

        if self.seen == Some(token) {
            return Ok(Found::Same);
        }
        // What this computer wrote, and the clipboard the watch starts on, are remembered and nothing more. What was sent
        // last is not the clipboard now, so it is sent again when the user copies it again.
        if !self.started || self.echo.is_token(token) {
            (self.started, self.seen, self.last) = (true, Some(token), None);

            return Ok(Found::Same);
        }

        if backend.concealed().is_plain() {
            return Ok(Found::Changed {
                key: token,
                basis: Basis::Number,
            });
        }
        self.seen = Some(token);

        Ok(Found::Hidden)
    }

    /// The same for a system with no change number: the marks first, every time, then a hash of what is there.
    fn changed_unnumbered(&mut self, backend: &mut dyn Backend) -> Result<Found, Failure> {
        if !backend.concealed().is_plain() {
            // What is there now is not remembered: it is only this (a secret) that is not sent, and the clipboard that the
            // user copies next is looked at as new, even when it is one that was sent before the secret.
            (self.started, self.seen, self.last) = (true, None, None);
            (self.text_after, self.picture_after) = (None, None);

            return Ok(Found::Hidden);
        }
        let now = Instant::now();
        if self.text_after.is_some_and(|after| now < after) {
            return Ok(Found::Same);
        }

        let (key, basis) = match backend.text_key()? {
            Some(text) => {
                self.text_after = (text.bytes > BIG_TEXT).then(|| now + self.pace.big_text_every);
                if text.over {
                    return Ok(self.too_large(text.hash));
                }

                (text.hash, Basis::Text)
            }
            None => {
                self.text_after = None;
                if self.picture_after.is_some_and(|after| now < after) {
                    return Ok(Found::Same);
                }
                self.picture_after = Some(now + self.pace.picture_every);

                let Some((keyed, basis)) = Self::picture_or_html(backend)? else {
                    // Nothing that is found by hashing: remembered as nothing, so it is not taken by the library (which
                    // would read it whole, and again at every look) and what comes after it is sent.
                    (self.started, self.seen, self.last) = (true, Some(NOTHING), None);

                    return Ok(Found::Same);
                };
                if keyed.over {
                    return Ok(self.too_large(keyed.hash));
                }

                (keyed.hash, basis)
            }
        };

        if self.seen == Some(key) {
            return Ok(Found::Same);
        }
        if !self.started {
            (self.started, self.seen) = (true, Some(key));

            return Ok(Found::Same);
        }

        Ok(Found::Changed { key, basis })
    }

    /// What a clipboard with no text holds, if it is found by hashing: a picture, else formatted text alone.
    fn picture_or_html(backend: &mut dyn Backend) -> Result<Option<(Keyed, Basis)>, Failure> {
        if let Some(picture) = backend.image_key()? {
            return Ok(Some((picture, Basis::Picture)));
        }

        Ok(backend.html_key()?.map(|html| (html, Basis::Html)))
    }

    /// A content that is over what is read for the sync (known before it is read whole, or decoded): it is remembered and
    /// nothing more, and it is not synced.
    fn too_large(&mut self, hash: u64) -> Found {
        if self.seen != Some(hash) {
            self.delivery.closed();
            tracing::debug!("the clipboard is too large to be read for the sync");
        }
        (self.started, self.seen, self.last) = (true, Some(hash), None);

        Found::Same
    }

    /// Whether what was read is still what `key` was found of, and not marked as a secret since: the marks and the content
    /// of a clipboard that has no change number are not read at the same moment, so a copy that came in between
    /// is found out here.
    fn holds(backend: &mut dyn Backend, basis: Basis, key: u64, taken: &Taken) -> Result<bool, Failure> {
        Ok(match basis {
            // The number may not move when a mark is added to what is there (a separate step of the program that copies).
            Basis::Number => backend.concealed().is_plain() && backend.probe()? == Some(key),
            Basis::Text => backend.concealed().is_plain() && text_of(taken).is_some_and(|text| echo::text(text) == key),
            // The key of a picture is a hash of its PNG, which cannot be made of the pixels that were read: it is asked again.
            Basis::Picture => {
                backend.concealed().is_plain()
                    && matches!(taken, Taken::Image(_))
                    && backend.image_key()?.is_some_and(|now| now.hash == key && !now.over)
            }
            Basis::Html => {
                backend.concealed().is_plain()
                    && matches!(taken, Taken::Html { html, alt: None } if echo::text(html) == key)
            }
        })
    }

    fn look(&mut self, backend: &mut dyn Backend, targets: &[NodeId]) -> Result<(), Failure> {
        let (key, basis) = match self.changed(backend)? {
            Found::Same => return Ok(()),
            Found::Hidden => {
                self.delivery.closed();
                // A secret in between: what was sent before it is sent again when it is copied again.
                self.last = None;

                return Ok(());
            }
            Found::Changed { key, basis } => (key, basis),
        };

        let taken = match read::take(backend) {
            Ok(taken) => taken,
            Err(Untaken::Clipboard(failure)) => return Err(failure),
            Err(Untaken::Files | Untaken::Empty) => {
                self.delivery.closed();
                (self.seen, self.last) = (Some(key), None);

                return Ok(());
            }
        };
        let fingerprint = echo::of_taken(&taken);

        if !Self::holds(backend, basis, key, &taken)? {
            return Ok(());
        }
        self.seen = Some(key);

        if self.last != Some(fingerprint) {
            self.delivery.closed();
        }
        // A content that this computer wrote is the last one dealt with: copying what was sent before it sends it again.
        if self.echo.contains(fingerprint) {
            self.last = Some(fingerprint);

            return Ok(());
        }
        if self.last == Some(fingerprint) {
            return Ok(());
        }
        self.last = Some(fingerprint);

        self.deliver(taken, fingerprint, targets);

        Ok(())
    }

    /// Hands the content to the outbox, or asks about it when it is over the limits. A picture is made a PNG first, on
    /// another thread.
    fn deliver(&self, taken: Taken, fingerprint: u64, targets: &[NodeId]) {
        let generation = self.delivery.supersede();

        let picture = match taken {
            Taken::Image(picture) => picture,
            other => {
                let Ok((content, kind)) = content_of(other) else {
                    tracing::debug!("the clipboard cannot be sent as it is");

                    return;
                };
                self.delivery.hand_over(content, kind, fingerprint, targets, generation);

                return;
            }
        };

        let (delivery, encode, targets) = (
            Arc::clone(&self.delivery),
            Arc::clone(&self.work.encode),
            targets.to_vec(),
        );

        (self.work.run)(Box::new(move || {
            let Ok(png) = encode(&picture) else {
                tracing::debug!("the clipboard cannot be sent as it is");

                return;
            };
            drop(picture);

            delivery.hand_over(
                ClipContent::Png(png),
                ClipKind::Image,
                fingerprint,
                &targets,
                generation,
            );
        }));
    }
}

/// The plain text of what was taken, which is what the clipboard's text was hashed of.
fn text_of(taken: &Taken) -> Option<&str> {
    match taken {
        Taken::Text(text) => Some(text),
        Taken::Html { alt, .. } => alt.as_deref(),
        Taken::Image(_) => None,
    }
}

impl Watching for Watch {
    fn tick(&mut self, clipboard: &mut dyn Open) -> Step {
        self.rebase_if_chosen();

        let targets = self.hub.targets().unwrap_or_default();
        if targets.is_empty() {
            self.end();

            return Step::Stop;
        }

        match clipboard.backend().and_then(|backend| self.look(backend, &targets)) {
            Ok(()) => {
                self.failures = 0;

                Step::Again(self.pace.every)
            }
            Err(failure) => {
                self.failures = self.failures.saturating_add(1);
                tracing::debug!(?failure, "the clipboard could not be watched");

                Step::Again(self.backoff())
            }
        }
    }
}
