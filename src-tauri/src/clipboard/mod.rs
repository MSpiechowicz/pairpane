//! The system clipboard, for sending it to a paired device and for what a device sends back, by command or kept in step
//! by itself. It is Rust only: the page asks `clip_send` to send the clipboard and never reads it or sets it, and the
//! content of a clipboard never reaches the page, a notification or a log.
//!
//! - [`thread`] owns the clipboard on a thread of its own, started when it is first needed and kept for the life of the app
//!   (what was put on the clipboard is served by this process on X11 and Wayland). [`backend`] is the system clipboard
//!   it drives, so the tests have a fake, and [`hints`] is what the system says of the clipboard besides its content
//!   (a number that changes with every copy, and whether a password manager marked it).
//! - [`read`] takes what is sent off it (which of its formats), and [`codec`] makes the PNG of a picture.
//! - [`sink`] is where a clipboard from a device is put (a picture only after the sandboxed helper decoded it), and
//!   [`announce`] tells the user, in the window or by a notification of the system.
//! - Kept in step with a device: [`watch`] looks at the clipboard on the clipboard thread while a device has it turned on
//!   for this computer, [`deliver`] hands what it found to the outbox or into a question (and makes a picture's PNG off the
//!   thread), [`outbox`] sends each change without waiting for the device, [`echo`] keeps what the sink wrote
//!   from being sent on, and [`ask`] holds the question about an item too large to send without asking. [`Syncer`] ties
//!   them to the link.
//!
//! One exception to decoding only in the sandboxed helper, accepted by the owner: sending reads the picture on the user's
//! own clipboard through `arboard`, which decodes it in the app's process (a PNG on Linux, a TIFF on macOS, a BMP or a PNG on
//! Windows). It is what the user copied on their own computer: it is read when they send it and, extended by the owner,
//! once for each change of the clipboard while a paired device has the clipboard kept in step with this computer (the user
//! turned that on for it; no clipboard is read while none has, and what a password manager marked as a secret is never
//! read for it). Nothing a device sent is decoded there: a received picture is decoded by the helper and only its pixels
//! are written. (The helper still names its decoder itself, so the TIFF decoder that `arboard` builds on macOS is never
//! used by it.)
//!
//! Three residuals of reading through `arboard`, which this app cannot change (they are the library's own reads):
//!
//! - The size of a picture is compared with the limit of the sync only after the library has decoded it, except on Wayland,
//!   where the PNG on offer is counted before: a picture whose PNG is over the limit is not decoded there (and not synced; see
//!   `watch.rs`). On the other systems an over-sized picture is decoded once, and then asked about.
//! - On Wayland the library reads what the owner of the clipboard gives through a pipe with no deadline and no cap
//!   (`arboard`'s `handle_clipboard_read`). The reads that find a change (`hints/wayland.rs`) have both, so a hung or huge
//!   owner is seen there first; but the read of the content that follows a change found (`read::take`) is the library's,
//!   so an owner that answers the first read and then hangs holds the clipboard thread for as long as it hangs. A device's
//!   clipboard waiting to be written waits for it only `thread::WAIT`, then is told the clipboard did not answer.
//! - A content that was found by hashing (no change number) and is swapped for another between the hash and the read is
//!   found out only after the library has read it (`watch::Watch::holds`), and then it is dropped, not sent. A picture
//!   that was swapped in is thus decoded by the library whatever its size (what was keyed was under the limit, what the
//!   library read may not be), and a text swapped for a larger one is read whole. Nothing of it is sent or kept.

use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Weak};

use pairpane_link::{ClipContent, Link, NodeId};
use tauri::AppHandle;
use tauri::async_runtime::spawn_blocking;

use crate::commands::view::read::helper_program;

pub mod announce;
pub mod ask;
pub mod backend;
pub mod codec;
pub mod deliver;
pub mod echo;
pub mod hints;
pub mod outbox;
pub mod read;
pub mod sink;
pub mod thread;
#[cfg(any(target_os = "linux", test))]
pub mod uris;
pub mod watch;

#[cfg(test)]
pub(crate) mod fake;

#[cfg(test)]
mod announce_tests;
#[cfg(test)]
mod codec_tests;
#[cfg(test)]
mod outbox_tests;
#[cfg(test)]
mod read_tests;
#[cfg(test)]
mod sink_tests;
#[cfg(test)]
mod thread_tests;
#[cfg(test)]
mod watch_tests;

use self::announce::{Announcer, ClipEvents, Native};
use self::ask::Asks;
use self::echo::Echo;
use self::outbox::{LinkTransport, Outbox, Transport};
use self::sink::{AppSink, helper_decoder};
use self::thread::ClipboardThread;
use self::watch::{Hub, Pace, Watch};

/// The clipboard of the app, as managed state: the thread that owns it and the channel its events go to.
pub struct Clipboard {
    thread: Arc<ClipboardThread>,
    events: Arc<ClipEvents>,
    sink: Arc<AppSink>,
    sync: Syncer,
    cancel: Arc<AtomicBool>,
}

/// What keeps the clipboard in step with the devices that have it turned on: it starts the watch for a link, and the
/// outbox and the questions are what the watch and the commands share. A handle: a clone is the same.
#[derive(Clone)]
pub struct Syncer {
    thread: Arc<ClipboardThread>,
    echo: Arc<Echo>,
    asks: Arc<Asks>,
    outbox: Arc<Outbox>,
    pace: Pace,
    /// Counts up whenever the user chooses the devices anew: a watch that sees it count starts over (see
    /// [`Watch::rebased_by`]).
    chosen: Arc<AtomicU64>,
}

impl Syncer {
    /// The sync of the clipboard of `thread`, which the sink that wrote `echo` serves, asking through `asks`.
    pub fn new(thread: Arc<ClipboardThread>, echo: Arc<Echo>, asks: Arc<Asks>) -> Self {
        Self {
            thread,
            echo,
            asks,
            outbox: Arc::default(),
            pace: Pace::default(),
            chosen: Arc::default(),
        }
    }

    /// The same, looking and waiting at another pace.
    #[cfg(test)]
    pub fn paced(mut self, pace: Pace, delays: outbox::Delays) -> Self {
        self.pace = pace;
        self.outbox = Arc::new(Outbox::with_delays(delays));

        self
    }

    pub fn asks(&self) -> Arc<Asks> {
        Arc::clone(&self.asks)
    }

    /// The link started: devices that were held back for a Pairpane that had to be updated are tried again, and the watch
    /// starts if a device is kept in step with. Answers at once; the link's files are read on a blocking thread.
    pub fn link_started(&self, link: &Arc<Link>) {
        let (syncer, link) = (self.clone(), Arc::clone(link));

        spawn_blocking(move || {
            syncer.outbox.reset_all();
            syncer.start(&link);
        });
    }

    /// The user chose whether the clipboard is kept in step with `node`: what was held back for it is let go, the watch that
    /// runs starts over (so what was copied while the choice was off is not sent, even if it was off and on again between
    /// two ticks of it), and a watch starts when it is on. Takes the locks of the link, so it runs on a blocking thread.
    pub fn chosen(&self, link: &Arc<Link>, node: &NodeId, sync: bool) {
        self.chosen.fetch_add(1, Ordering::AcqRel);
        self.outbox.reset(node);
        if sync {
            self.start(link);
        }
    }

    /// Starts the watch of the clipboard for `link`, unless no device is kept in step with: then nothing starts, the
    /// clipboard is not opened and no thread is made for it. Blocks (takes the locks of the link).
    pub fn start(&self, link: &Arc<Link>) {
        if link.clip_sync_targets().map_or(true, |targets| targets.is_empty()) {
            return;
        }

        let hub = Arc::new(LinkHub {
            link: Arc::downgrade(link),
            via: Arc::new(LinkTransport(Arc::downgrade(link))),
            outbox: Arc::clone(&self.outbox),
        });
        let watch = Watch::new(hub, Arc::clone(&self.asks), Arc::clone(&self.echo))
            .paced(self.pace)
            .rebased_by(Arc::clone(&self.chosen));

        self.thread.watch(Box::new(watch));
    }
}

/// The link, as the watch asks it: which devices, their names, and where a change goes.
struct LinkHub {
    link: Weak<Link>,
    via: Arc<dyn Transport>,
    outbox: Arc<Outbox>,
}

impl Hub for LinkHub {
    fn targets(&self) -> Option<Vec<NodeId>> {
        self.link.upgrade()?.clip_sync_targets().ok()
    }

    fn names(&self, targets: &[NodeId]) -> Vec<String> {
        let Some(devices) = self.link.upgrade().and_then(|link| link.devices().ok()) else {
            return Vec::new();
        };

        targets
            .iter()
            .filter_map(|node| devices.iter().find(|device| device.node_id == *node))
            .map(|device| device.name.clone())
            .collect()
    }

    fn offer(&self, targets: &[NodeId], content: Arc<ClipContent>) {
        for node in targets {
            self.outbox.offer(&self.via, *node, Arc::clone(&content));
        }
    }
}

/// The executable of the helper that decodes a picture: the app itself.
fn program() -> io::Result<PathBuf> {
    helper_program()
}

impl Clipboard {
    /// The clipboard of `app`. Nothing is opened yet: the thread starts with the first use (the sink writing a clipboard, a
    /// command reading it, or the watch of a device that is kept in step).
    pub fn new(app: AppHandle) -> Self {
        let thread = Arc::new(ClipboardThread::system());
        let events = Arc::new(ClipEvents::default());
        let cancel = Arc::new(AtomicBool::new(false));
        let announce = Arc::new(Announcer::new(Arc::clone(&events), Arc::new(Native(app))));
        let sink = Arc::new(AppSink::new(
            Arc::clone(&thread),
            helper_decoder(program),
            announce.clone(),
            Arc::clone(&cancel),
        ));
        let sync = Syncer::new(Arc::clone(&thread), sink.echo(), Arc::new(Asks::new(announce)));

        Self {
            thread,
            events,
            sink,
            sync,
            cancel,
        }
    }

    /// What keeps the clipboard in step with the devices that have it turned on.
    pub fn syncer(&self) -> Syncer {
        self.sync.clone()
    }

    pub fn thread(&self) -> Arc<ClipboardThread> {
        Arc::clone(&self.thread)
    }

    pub fn events(&self) -> &ClipEvents {
        &self.events
    }

    /// Where the link puts a clipboard that a device sent.
    pub fn sink(&self) -> Arc<AppSink> {
        Arc::clone(&self.sink)
    }

    /// As the app exits: a picture that is being decoded stops its helper, and no clipboard is written after this.
    pub fn shut_down(&self) {
        self.cancel.store(true, Ordering::Release);
    }
}
