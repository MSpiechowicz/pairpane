//! The system clipboard, for sending it to a paired device and for what a device sends back. It is Rust only: the page asks
//! `clip_send` to send the clipboard and never reads it or sets it, and the content of a clipboard never reaches the page, a
//! notification or a log.
//!
//! - [`thread`] owns the clipboard on a thread of its own, started when it is first needed and kept for the life of the app
//!   (what was put on the clipboard is served by this process on X11 and Wayland). [`backend`] is the system clipboard
//!   it drives, so the tests have a fake.
//! - [`read`] takes what is sent off it (which of its formats), and [`codec`] makes the PNG of a picture.
//! - [`sink`] is where a clipboard from a device is put (a picture only after the sandboxed helper decoded it), and
//!   [`announce`] tells the user, in the window or by a notification of the system.
//!
//! One exception to decoding only in the sandboxed helper, accepted by the owner: sending reads the picture on the user's
//! own clipboard through `arboard`, which decodes it in the app's process (a PNG on Linux, a TIFF on macOS, a BMP or a PNG on
//! Windows). It is what the user copied on their own computer, and it is read only when they send it. Nothing a device
//! sent is decoded there: a received picture is decoded by the helper and only its pixels are written. (The helper still
//! names its decoder itself, so the TIFF decoder that `arboard` builds on macOS is never used by it.)

use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tauri::AppHandle;

use crate::commands::view::read::helper_program;

pub mod announce;
pub mod backend;
pub mod codec;
pub mod read;
pub mod sink;
pub mod thread;

#[cfg(test)]
pub(crate) mod fake;

#[cfg(test)]
mod announce_tests;
#[cfg(test)]
mod codec_tests;
#[cfg(test)]
mod read_tests;
#[cfg(test)]
mod sink_tests;
#[cfg(test)]
mod thread_tests;

use self::announce::{Announcer, ClipEvents, Native};
use self::sink::{AppSink, helper_decoder};
use self::thread::ClipboardThread;

/// The clipboard of the app, as managed state: the thread that owns it and the channel its events go to.
pub struct Clipboard {
    thread: Arc<ClipboardThread>,
    events: Arc<ClipEvents>,
    sink: Arc<AppSink>,
    cancel: Arc<AtomicBool>,
}

/// The executable of the helper that decodes a picture: the app itself.
fn program() -> io::Result<PathBuf> {
    helper_program()
}

impl Clipboard {
    /// The clipboard of `app`. Nothing is opened yet: the thread starts with the first use.
    pub fn new(app: AppHandle) -> Self {
        let thread = Arc::new(ClipboardThread::system());
        let events = Arc::new(ClipEvents::default());
        let cancel = Arc::new(AtomicBool::new(false));
        let announce = Arc::new(Announcer::new(Arc::clone(&events), Arc::new(Native(app))));
        let sink = Arc::new(AppSink::new(
            Arc::clone(&thread),
            helper_decoder(program),
            announce,
            Arc::clone(&cancel),
        ));

        Self {
            thread,
            events,
            sink,
            cancel,
        }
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
