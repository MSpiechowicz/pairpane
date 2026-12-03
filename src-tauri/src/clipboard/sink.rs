//! Where a clipboard that a paired device sent goes: this computer's clipboard. The link hands it over on a blocking thread
//! and waits for it for 45 seconds at the most (`pairpane_link::ClipSink`).
//!
//! Text and formatted text are set as they are. A picture arrives as the bytes of a PNG, which came from another device
//! and are as untrusted as any file, so they are decoded only in the sandboxed helper process
//! (`pairpane_core::view::thumb::decode_png_full`, with the caps and the deadline it has) and the pixels it answers with
//! are what is set. A picture that does not decode is refused as bad content and the clipboard stays as it was. One
//! clipboard is written at a time. When it is written, the user is told (see `announce.rs`), unless the device sent it by
//! itself because the clipboards are kept in step (nobody here asked for it, so nothing is shown: a clipboard that is
//! synced is told of to nobody). A clipboard that the user of the device sent as a secret is written where the system's
//! history of clipboards does not keep it (see [`Backend::set_text`]).
//!
//! Right after a successful write, on the clipboard thread, the fingerprint of what was written and the change number the
//! clipboard had then are recorded (see `echo.rs`), so the watch never sends on what a device sent here: the clipboard
//! of this computer is not sent back to the device it came from, nor on to another.
//!
//! The link does not stop a call it has stopped waiting for, so nothing is written unless the clipboard is still wanted
//! (`pairpane_link::Wanted`: the device is still paired and accepted, and the link is still waiting). That is asked three
//! times: once the turn to write has come (a call waits for the one before it), once the picture is decoded (which can
//! take most of a minute), and a last time on the clipboard thread right before the write, where a job that waited in
//! the queue meets it too (where the app exiting is asked as well). A call that is no longer wanted answers
//! [`ClipRefusal::NotWanted`] and changes nothing. What is to be written is held by the call, not by the job that waits in
//! the clipboard thread's queue (see `ClipboardThread::run_with`), so a call that has stopped waiting does not leave a
//! decoded picture behind in the queue.

use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use pairpane_core::model::ClipKind;
use pairpane_core::view::thumb::{Picture, decode_png_full};
use pairpane_link::{ClipContent, ClipOrigin, ClipRefusal, ClipSink, Wanted};

use super::announce::Announce;
use super::backend::{Backend, Failure};
use super::echo::{self, Echo};
use super::thread::ClipboardThread;

/// Decodes the bytes of a PNG: the helper process in the app, a stand-in in the tests (which are not the app's executable,
/// so there is no helper to start).
pub type Decode = Arc<dyn Fn(Vec<u8>, &AtomicBool) -> io::Result<Picture> + Send + Sync>;

/// The decoder of the app: the helper, which is the app's own executable (`program` finds it).
pub fn helper_decoder(program: fn() -> io::Result<PathBuf>) -> Decode {
    Arc::new(move |bytes, cancel| decode_png_full(bytes, cancel, &program()?))
}

/// What the link's receiving side puts a clipboard through.
pub struct AppSink {
    thread: Arc<ClipboardThread>,
    decode: Decode,
    announce: Arc<dyn Announce>,
    /// Raised when the app exits, so a helper that is decoding stops with it.
    cancel: Arc<AtomicBool>,
    /// Held while a clipboard is written, so two devices' clipboards do not interleave.
    writing: Mutex<()>,
    /// What was written, for the watch.
    echo: Arc<Echo>,
}

impl AppSink {
    pub fn new(
        thread: Arc<ClipboardThread>,
        decode: Decode,
        announce: Arc<dyn Announce>,
        cancel: Arc<AtomicBool>,
    ) -> Self {
        Self {
            thread,
            decode,
            announce,
            cancel,
            writing: Mutex::new(()),
            echo: Arc::default(),
        }
    }

    /// What was written lately: the watch asks it what not to send.
    pub fn echo(&self) -> Arc<Echo> {
        Arc::clone(&self.echo)
    }

    /// Writes with `set` on the clipboard thread, when `still` says it is wanted, and records it as written (its
    /// `fingerprint`, and the change number after it) before the thread does anything else.
    fn write<P: Send + 'static>(
        &self,
        still: impl Fn() -> bool + Send + 'static,
        payload: P,
        (fingerprint, concealed): (u64, bool),
        set: fn(&mut dyn Backend, P, bool) -> Result<(), Failure>,
    ) -> Result<(), Failure> {
        let echo = Arc::clone(&self.echo);

        self.thread.run_with(still, payload, move |clipboard, payload| {
            set(clipboard, payload, concealed)?;
            echo.record(fingerprint, clipboard.probe().ok().flatten());

            Ok(())
        })
    }

    fn wanted(wanted: &Wanted) -> Result<(), ClipRefusal> {
        if wanted.is_wanted() {
            return Ok(());
        }

        Err(ClipRefusal::NotWanted)
    }

    /// What a decode that failed is told to the sender as: a file that is no picture, or is over the caps, is bad content;
    /// a helper that could not run (or was stopped) is a clipboard that could not be written.
    fn refusal(error: &io::Error) -> ClipRefusal {
        match error.kind() {
            io::ErrorKind::Unsupported | io::ErrorKind::InvalidInput | io::ErrorKind::InvalidData => {
                ClipRefusal::BadContent
            }
            _ => ClipRefusal::Clipboard,
        }
    }
}

impl ClipSink for AppSink {
    fn put(&self, from_name: &str, clip: ClipContent, origin: ClipOrigin, wanted: &Wanted) -> Result<(), ClipRefusal> {
        let _one_at_a_time = self.writing.lock().unwrap_or_else(PoisonError::into_inner);
        if self.cancel.load(Ordering::Acquire) {
            return Err(ClipRefusal::Clipboard);
        }
        Self::wanted(wanted)?;

        // On the clipboard thread, right before the write, the question is asked again. The app exiting is part of it: a job
        // that is still waiting for its turn when the app shuts down writes nothing.
        let asked = wanted.clone();
        let cancel = Arc::clone(&self.cancel);
        let still = move || !cancel.load(Ordering::Acquire) && asked.is_wanted();
        let concealed = origin.is_concealed();
        let (kind, written) = match clip {
            ClipContent::Text(text) => {
                let fingerprint = echo::text(&text);

                (
                    ClipKind::Text,
                    self.write(still, text, (fingerprint, concealed), |clipboard, text, concealed| {
                        clipboard.set_text(&text, concealed)
                    }),
                )
            }
            ClipContent::Html { html, alt } => {
                let fingerprint = echo::html(&html, alt.as_deref());

                (
                    ClipKind::RichText,
                    self.write(
                        still,
                        (html, alt),
                        (fingerprint, concealed),
                        |clipboard, (html, alt), concealed| clipboard.set_html(&html, alt.as_deref(), concealed),
                    ),
                )
            }
            ClipContent::Png(bytes) => {
                let picture = (self.decode)(bytes, &self.cancel).map_err(|error| {
                    tracing::debug!(kind = ?error.kind(), "a received picture was not decoded");

                    Self::refusal(&error)
                })?;
                Self::wanted(wanted)?;
                let fingerprint = echo::picture(&picture);

                (
                    ClipKind::Image,
                    self.write(
                        still,
                        picture,
                        (fingerprint, concealed),
                        |clipboard, picture, concealed| clipboard.set_image(picture, concealed),
                    ),
                )
            }
        };

        written.map_err(|failure: Failure| {
            tracing::debug!(?failure, "a received clipboard was not written");

            match failure {
                Failure::Withdrawn => ClipRefusal::NotWanted,
                _ => ClipRefusal::Clipboard,
            }
        })?;
        // A clipboard that came by itself was asked for by nobody here, and is told to nobody.
        if origin != ClipOrigin::Synced {
            self.announce.received(from_name, kind);
        }

        Ok(())
    }
}
