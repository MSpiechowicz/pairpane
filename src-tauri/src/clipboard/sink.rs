//! Where a clipboard that a paired device sent goes: this computer's clipboard. The link hands it over on a blocking thread
//! and waits for it for 45 seconds at the most (`pairpane_link::ClipSink`).
//!
//! Text and formatted text are set as they are. A picture arrives as the bytes of a PNG, which came from another device
//! and are as untrusted as any file, so they are decoded only in the sandboxed helper process
//! (`pairpane_core::view::thumb::decode_png_full`, with the caps and the deadline it has) and the pixels it answers with
//! are what is set. A picture that does not decode is refused as bad content and the clipboard stays as it was. One
//! clipboard is written at a time. When it is written, the user is told (see `announce.rs`).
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
use pairpane_link::{ClipContent, ClipRefusal, ClipSink, Wanted};

use super::announce::Announce;
use super::backend::Failure;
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
        }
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
    fn put(&self, from_name: &str, clip: ClipContent, wanted: &Wanted) -> Result<(), ClipRefusal> {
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
        let (kind, written) = match clip {
            ClipContent::Text(text) => (
                ClipKind::Text,
                self.thread
                    .run_with(still, text, |clipboard, text| clipboard.set_text(&text)),
            ),
            ClipContent::Html { html, alt } => (
                ClipKind::RichText,
                self.thread.run_with(still, (html, alt), |clipboard, (html, alt)| {
                    clipboard.set_html(&html, alt.as_deref())
                }),
            ),
            ClipContent::Png(bytes) => {
                let picture = (self.decode)(bytes, &self.cancel).map_err(|error| {
                    tracing::debug!(kind = ?error.kind(), "a received picture was not decoded");

                    Self::refusal(&error)
                })?;
                Self::wanted(wanted)?;

                (
                    ClipKind::Image,
                    self.thread
                        .run_with(still, picture, |clipboard, picture| clipboard.set_image(picture)),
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
        self.announce.received(from_name, kind);

        Ok(())
    }
}
