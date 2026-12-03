//! What the clipboard thread drives: the system clipboard, as plain data in and out. The real one is [`System`] (the
//! `arboard` crate); the tests have a fake (`fake.rs`), so what is read and what is set is tried without a desktop.

use std::borrow::Cow;

use arboard::{Clipboard, Error, ImageData};
use pairpane_core::view::thumb::Picture;

/// Why the clipboard could not be used. None carries the system's text: it can hold details, and the clipboard's own
/// content must never reach a log or the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// The system's clipboard could not be opened (no display, or it is not reachable).
    Unavailable,
    /// The clipboard is held by another program, or refused the read or the write.
    Failed,
    /// The clipboard thread did not answer in time.
    TimedOut,
    /// The clipboard thread is busy with a job and has another waiting, so this one was refused at once.
    Busy,
    /// The job was not run because its caller had stopped waiting or did not want it any more.
    Withdrawn,
}

/// The system clipboard. Every read answers `None` for a format that is not on it, and an error only when the clipboard
/// itself could not be used.
pub trait Backend: Send {
    /// The plain text on the clipboard.
    fn text(&mut self) -> Result<Option<String>, Failure>;

    /// The formatted text (HTML) on the clipboard.
    fn html(&mut self) -> Result<Option<String>, Failure>;

    /// The picture on the clipboard, as RGBA pixels.
    fn image(&mut self) -> Result<Option<Picture>, Failure>;

    /// Whether files (and not their names as text) are on the clipboard.
    fn has_files(&mut self) -> Result<bool, Failure>;

    /// Makes `text` the clipboard.
    fn set_text(&mut self, text: &str) -> Result<(), Failure>;

    /// Makes `html` the clipboard, with `alt` as its plain text for the programs that do not paste formatting.
    fn set_html(&mut self, html: &str, alt: Option<&str>) -> Result<(), Failure>;

    /// Makes `picture` the clipboard.
    fn set_image(&mut self, picture: Picture) -> Result<(), Failure>;
}

/// The system clipboard through `arboard`. It is opened once and kept, because on X11 and Wayland what was put on the
/// clipboard is served by the program that put it there, for as long as the [`Clipboard`] lives (the app lives on in the
/// tray with its window closed, and what was received must stay pasteable).
pub struct System(Clipboard);

impl System {
    /// Opens the clipboard of the system.
    pub fn open() -> Result<Box<dyn Backend>, Failure> {
        match Clipboard::new() {
            Ok(clipboard) => Ok(Box::new(Self(clipboard))),
            Err(_) => {
                tracing::debug!("the system clipboard could not be opened");

                Err(Failure::Unavailable)
            }
        }
    }
}

/// `Some` for what was read, `None` for a format that is not there, and a failure for a clipboard that could not be used.
fn present<T>(read: Result<T, Error>) -> Result<Option<T>, Failure> {
    match read {
        Ok(value) => Ok(Some(value)),
        Err(Error::ContentNotAvailable | Error::ConversionFailure | Error::ClipboardNotSupported) => Ok(None),
        Err(_) => {
            tracing::debug!("the system clipboard could not be read");

            Err(Failure::Failed)
        }
    }
}

fn written(write: Result<(), Error>) -> Result<(), Failure> {
    write.map_err(|_| {
        tracing::debug!("the system clipboard could not be written");

        Failure::Failed
    })
}

impl Backend for System {
    fn text(&mut self) -> Result<Option<String>, Failure> {
        present(self.0.get().text())
    }

    fn html(&mut self) -> Result<Option<String>, Failure> {
        present(self.0.get().html())
    }

    fn image(&mut self) -> Result<Option<Picture>, Failure> {
        let Some(image) = present(self.0.get().image())? else {
            return Ok(None);
        };
        let (Ok(width), Ok(height)) = (u32::try_from(image.width), u32::try_from(image.height)) else {
            return Ok(None);
        };

        Ok(Some(Picture {
            width,
            height,
            rgba: image.bytes.into_owned(),
        }))
    }

    fn has_files(&mut self) -> Result<bool, Failure> {
        Ok(present(self.0.get().file_list())?.is_some_and(|files| !files.is_empty()))
    }

    fn set_text(&mut self, text: &str) -> Result<(), Failure> {
        written(self.0.set().text(text))
    }

    fn set_html(&mut self, html: &str, alt: Option<&str>) -> Result<(), Failure> {
        written(self.0.set().html(html, alt))
    }

    fn set_image(&mut self, picture: Picture) -> Result<(), Failure> {
        let (Ok(width), Ok(height)) = (usize::try_from(picture.width), usize::try_from(picture.height)) else {
            return Err(Failure::Failed);
        };

        written(self.0.set().image(ImageData {
            width,
            height,
            bytes: Cow::Owned(picture.rgba),
        }))
    }
}
