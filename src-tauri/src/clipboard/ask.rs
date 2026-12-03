//! The questions about a clipboard that is too large to be sent by itself, and what is remembered of them.
//!
//! A clipboard over the limits of the sync (see `watch.rs`) is not sent to the devices it is kept in step with before the
//! user says so. They are asked once for each distinct clipboard: the fingerprint of every one that was asked about is
//! kept (the last [`MEMORY`] of them, in memory only, gone with the app), and an item that is on it is never asked about
//! again, whether the answer was yes, no or none. At most one question is open: the clipboard is one thing, and a question
//! about what it held before it changed is closed ([`Asks::clear`]).
//!
//! What the page and the system are told ("asked", "gone") is not told by the one who opens or closes a question: that is the
//! clipboard thread, or a command, and a notification daemon that hangs (or a main thread that is busy, which `in_front`
//! waits for) must not stall it. The tellings are queued, in the order the book changed in, and one thread of its own tells
//! them one after the other, so the page never gets a "gone" before its "asked" (a card that would stay for ever).
//!
//! A question holds only what the card shows (an id, what kind of thing, how large, which devices) and the fingerprint of
//! the clipboard it was about, which the answer compares with the clipboard of that moment. It never holds the content.

use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{SendError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use pairpane_core::model::ClipKind;

use super::announce::Announce;

/// How many fingerprints of clipboards that were asked about are remembered.
pub const MEMORY: usize = 64;

/// An open question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    pub id: u64,
    /// The clipboard it is about.
    pub fingerprint: u64,
    pub kind: ClipKind,
    pub bytes: u64,
    /// The names of the devices it would go to.
    pub devices: Vec<String>,
}

#[derive(Default)]
struct Book {
    asked: VecDeque<u64>,
    open: Option<Pending>,
}

/// What the user is told about a question.
enum Telling {
    Asked {
        id: u64,
        kind: ClipKind,
        bytes: u64,
        devices: Vec<String>,
    },
    Gone(u64),
}

/// Where the tellings go: to the thread that tells them, or (when that thread could not be made) told by whoever changes the
/// book, in its order. `Inline` tells under the book's lock, so a slow announcement holds the questions up meanwhile and an
/// announcement must never call back into [`Asks`]; it is only the fallback for a thread that could not be made, and the
/// tests' way to tell at once.
enum Teller {
    Queue(Sender<Telling>, Arc<dyn Announce>),
    Inline(Arc<dyn Announce>),
}

fn tell(announce: &dyn Announce, telling: Telling) {
    match telling {
        Telling::Asked {
            id,
            kind,
            bytes,
            devices,
        } => announce.asked(id, kind, bytes, &devices),
        Telling::Gone(id) => announce.ask_gone(id),
    }
}

/// Tells it; a telling that panics is lost, and the ones after it are still told.
fn told_safely(announce: &dyn Announce, telling: Telling) {
    if catch_unwind(AssertUnwindSafe(|| tell(announce, telling))).is_err() {
        tracing::warn!("telling of a clipboard question failed");
    }
}

impl Teller {
    /// Queues the tellings; the thread ends with the last sender.
    fn queued(announce: Arc<dyn Announce>) -> Self {
        let (sender, receiver) = channel();
        let told = Arc::clone(&announce);
        let thread = std::thread::Builder::new()
            .name("clip-announce".to_owned())
            .spawn(move || {
                for telling in receiver {
                    told_safely(told.as_ref(), telling);
                }
            });

        match thread {
            Ok(_) => Self::Queue(sender, announce),
            Err(_) => {
                tracing::warn!("the thread that tells of clipboard questions could not be made");

                Self::Inline(announce)
            }
        }
    }

    /// Hands over what is to be told; it never waits for the telling to be done (but where it is made inline).
    fn tell(&self, telling: Telling) {
        match self {
            Self::Queue(sender, announce) => {
                // The thread is gone (it could not be left running): told here, in its order, rather than never.
                if let Err(SendError(telling)) = sender.send(telling) {
                    tracing::warn!("the thread that tells of clipboard questions has ended");
                    told_safely(announce.as_ref(), telling);
                }
            }
            Self::Inline(announce) => told_safely(announce.as_ref(), telling),
        }
    }
}

/// The open question and the memory of the ones asked.
pub struct Asks {
    teller: Teller,
    book: Mutex<Book>,
    /// The next id: it starts at the time in milliseconds, so one is never the id of an earlier run's question that a page
    /// still shows.
    next: AtomicU64,
}

impl Asks {
    pub fn new(announce: Arc<dyn Announce>) -> Self {
        Self::telling(Teller::queued(announce))
    }

    fn telling(teller: Teller) -> Self {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(1, |since| u64::try_from(since.as_millis()).unwrap_or(1));

        Self {
            teller,
            book: Mutex::new(Book::default()),
            next: AtomicU64::new(now),
        }
    }

    /// The same, with what is told said by whoever changes the book, before it returns: what a test that looks at what was
    /// told right after (with no other thread to wait for) needs.
    #[cfg(test)]
    pub fn inline(announce: Arc<dyn Announce>) -> Self {
        Self::telling(Teller::Inline(announce))
    }

    fn book(&self) -> std::sync::MutexGuard<'_, Book> {
        self.book.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Asks the user whether to send the clipboard `fingerprint` (`kind`, `bytes` large) to `devices`, unless it was asked
    /// about before or `current` says it is not the clipboard any more. `true` when a question was opened.
    ///
    /// `current` is called with the book locked, and what is to be told is queued under the same lock: the watch lets go of
    /// a clipboard before it closes the question about it ([`Asks::clear`]), so a question that is opened after it was let go
    /// of is refused here (with the check made outside, the question could be opened just after it was cleared, and stay),
    /// and what the page is told ("asked", "gone") reaches it in the order it happened in. Queued, not told: the book is
    /// locked for no longer than it takes to change it.
    pub fn ask(
        &self,
        fingerprint: u64,
        kind: ClipKind,
        bytes: u64,
        devices: Vec<String>,
        current: impl FnOnce() -> bool,
    ) -> bool {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let mut book = self.book();
        if !current() || book.asked.contains(&fingerprint) {
            return false;
        }

        if book.asked.len() == MEMORY {
            book.asked.pop_front();
        }
        book.asked.push_back(fingerprint);

        let replaced = book.open.replace(Pending {
            id,
            fingerprint,
            kind,
            bytes,
            devices: devices.clone(),
        });
        if let Some(old) = replaced {
            self.teller.tell(Telling::Gone(old.id));
        }
        self.teller.tell(Telling::Asked {
            id,
            kind,
            bytes,
            devices,
        });

        true
    }

    /// Closes the open question, if there is one: the clipboard it was about is no longer the clipboard.
    pub fn clear(&self) {
        let mut book = self.book();

        if let Some(question) = book.open.take() {
            self.teller.tell(Telling::Gone(question.id));
        }
    }

    /// Takes the question `id` to answer it; `None` when it is not the open one (it ended, or the page is out of date). The
    /// page is told it is closed, so a card that was answered from elsewhere is gone too.
    pub fn take(&self, id: u64) -> Option<Pending> {
        let mut book = self.book();
        if book.open.as_ref().map(|open| open.id) != Some(id) {
            return None;
        }
        let taken = book.open.take();
        self.teller.tell(Telling::Gone(id));

        taken
    }
}
