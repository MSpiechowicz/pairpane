//! What of the clipboard is sent to a device. A clipboard can hold several formats of one thing, and the receiver gets one
//! shape of them:
//!
//! 1. plain text, with the formatted text (HTML) beside it when there is one, so a program that pastes formatting has it
//!    and one that does not gets the plain text;
//! 2. else a picture;
//! 3. else formatted text alone.
//!
//! A clipboard that holds files is not content: `clip_send` looks for the files first (`Backend::files`) and copies them into
//! the device's Inbox (`commands/clip/files.rs`), and what is left here for a clipboard that has files is a race (they were
//! not there when it was looked at). One that holds nothing of those is empty. Files are looked for first: a file manager
//! puts the paths of the files it copied on the clipboard as text as well (and as a list of addresses), which is not what the
//! user copied and is not sent in place of the files. The clipboard that is kept in step by itself never sends files.

use pairpane_core::view::thumb::Picture;

use super::backend::{Backend, Failure};

/// What was taken off the clipboard.
#[derive(Debug, PartialEq, Eq)]
pub enum Taken {
    Text(String),
    Html { html: String, alt: Option<String> },
    Image(Picture),
}

/// Why nothing was taken.
#[derive(Debug, PartialEq, Eq)]
pub enum Untaken {
    /// Files are on the clipboard: they are not content (see above).
    Files,
    /// Nothing that can be sent is on the clipboard.
    Empty,
    /// The clipboard could not be used.
    Clipboard(Failure),
}

impl From<Failure> for Untaken {
    fn from(failure: Failure) -> Self {
        Self::Clipboard(failure)
    }
}

/// Reads the clipboard by the rules above. A format that is empty is as good as one that is not there.
pub fn take(backend: &mut dyn Backend) -> Result<Taken, Untaken> {
    // A clipboard that cannot say whether it has files is taken as having none: the reads below say what is wrong with it.
    if backend.has_files().unwrap_or(false) {
        return Err(Untaken::Files);
    }

    if let Some(text) = backend.text()?.filter(|text| !text.is_empty()) {
        // The formatted text is a bonus: a clipboard that cannot give it still gives the text.
        return Ok(match backend.html().ok().flatten().filter(|html| !html.is_empty()) {
            Some(html) => Taken::Html { html, alt: Some(text) },
            None => Taken::Text(text),
        });
    }

    if let Some(picture) = backend.image()?.filter(|picture| !picture.rgba.is_empty()) {
        return Ok(Taken::Image(picture));
    }

    if let Some(html) = backend.html()?.filter(|html| !html.is_empty()) {
        return Ok(Taken::Html { html, alt: None });
    }

    Err(Untaken::Empty)
}
