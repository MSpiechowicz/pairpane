//! Sending the clipboard to a paired device over the link: one send is one connection and one stream, ALPN
//! [`CLIP_ALPN`]. The sending device offers what it has (a text, formatted text with its plain text beside it, or a
//! picture), the other answers whether it takes it, the bytes follow, and it says whether it made them its clipboard.
//!
//! The receiving side ([`serve`]) takes a clipboard only from a paired device the user has not turned away (see
//! [`store`]), one at a time from each device and two at a time in all, and hands it to a [`ClipSink`] that the app sets:
//! this crate never touches the system clipboard, and a picture reaches the sink as the bytes of a PNG that the app
//! decodes where it decodes any file it does not trust. The control characters of a text are taken out on the way in
//! (see [`proto`]), so no sink is given an escape sequence to paste. Nothing of the content is kept or logged here.
//!
//! The user sends the clipboard with a command, and it can also be kept in step with a device without one (the user
//! turns that on for the device, and the device does the same for this one): then each side sends the changes of its
//! clipboard as they come, as automatic offers, and the receiver takes them only from a device that is accepted and kept
//! in step. A sink is told which it was ([`ClipOrigin`]), so a clipboard that was sent on request is told apart from one
//! that came by itself, and so is a content that was marked as a secret.
//!
//! The wire is described in [`proto`]; the frames are those of the files protocol.

mod proto;
mod send;
mod serve;
mod state;
mod store;
mod wanted;

use crate::error::{Error, Result};

pub(crate) use send::send;
pub(crate) use serve::serve_clip;
pub(crate) use state::ClipState;
pub use store::{CLIP_FILE_NAME, ClipSetting, ClipStore};
pub use wanted::Wanted;

/// The ALPN of the clipboard protocol.
pub const CLIP_ALPN: &[u8] = b"pairpane/clip/1";

/// The most bytes of plain text, or of formatted text, that are sent.
pub const MAX_TEXT_BYTES: usize = 16 * 1024 * 1024;

/// The most bytes of a picture (a PNG) that are sent.
pub const MAX_PNG_BYTES: usize = 64 * 1024 * 1024;

/// What a clipboard holds, one of the shapes the protocol carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipContent {
    /// Plain text. What a device sent has no control characters but tab and line ends.
    Text(String),
    /// Formatted text (HTML), with the plain text to use where formatting is not wanted, when there is one.
    Html {
        /// The HTML.
        html: String,
        /// The same text as plain text.
        alt: Option<String>,
    },
    /// A picture, as the bytes of a PNG file.
    Png(Vec<u8>),
}

impl ClipContent {
    /// The parts that are sent, in the order the protocol has them, with their sizes: an empty alternative is left out,
    /// and a clipboard with nothing in it, or more than a part may hold, is an error ([`Error::ClipRejected`],
    /// [`Error::ClipTooLarge`]).
    pub(super) fn parts(&self) -> Result<Vec<(proto::Kind, &[u8])>> {
        let parts = match self {
            Self::Text(text) => vec![(proto::Kind::Text, text.as_bytes())],
            Self::Html { html, alt } => {
                let mut parts = vec![(proto::Kind::Html, html.as_bytes())];
                parts.extend(
                    alt.iter()
                        .filter(|alt| !alt.is_empty())
                        .map(|alt| (proto::Kind::Text, alt.as_bytes())),
                );
                parts
            }
            Self::Png(png) => vec![(proto::Kind::Png, png.as_slice())],
        };

        if parts.iter().any(|(_, bytes)| bytes.is_empty()) {
            return Err(Error::ClipRejected);
        }
        if parts.iter().any(|(kind, bytes)| bytes.len() > kind.cap()) {
            return Err(Error::ClipTooLarge);
        }

        Ok(parts)
    }
}

/// How a clipboard came to this computer, which a [`ClipSink`] is told with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipOrigin {
    /// The user of the other device sent it with a command. `concealed` is when they said it holds a secret (a
    /// password), which the sink keeps out of any history of clipboards.
    Sent {
        /// Whether the content is marked as a secret.
        concealed: bool,
    },
    /// The other device sent it by itself, because the clipboards of the two are kept in step. It is never a secret, and
    /// it is never sent on from here.
    Synced,
}

impl ClipOrigin {
    /// Whether the content is marked as a secret: only what a user sent with a command can be.
    pub fn is_concealed(self) -> bool {
        matches!(self, Self::Sent { concealed: true })
    }
}

/// Why a [`ClipSink`] did not take a clipboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipRefusal {
    /// The content is not usable (a picture that does not decode, or is too large to be one).
    BadContent,
    /// The system clipboard could not be written to.
    Clipboard,
    /// Nothing was written, because [`Wanted::is_wanted`] said the clipboard was not wanted any more: the device was
    /// turned away meanwhile (the sender is told so), or the link had stopped waiting (it already told the sender).
    NotWanted,
}

/// Where a clipboard that a paired device sent goes. The app sets one with [`Link::set_clip_sink`](crate::Link); until it
/// does, a device that wants to send is told this one cannot take it.
pub trait ClipSink: Send + Sync {
    /// Makes `clip`, which `from_name` (the name of the paired device) sent in the way `origin` says, the clipboard of
    /// this computer. It is called on a thread meant for blocking work and is waited for 45 seconds at the most; the
    /// sender is told [`Error::ClipRejected`] when it fails or takes longer.
    ///
    /// A [`ClipOrigin::Synced`] clipboard was not asked for by anyone at this computer, so the sink shows nothing of it
    /// and must not send it on (it would reach the device it came from again). A concealed one is put where a history
    /// of clipboards does not keep it, when the system has such a place.
    ///
    /// The link does not stop a call that it has stopped waiting for, so the sink asks `wanted` right before it writes the
    /// system clipboard (on the thread that writes, after any wait for it and any decoding) and writes nothing when it
    /// is not, answering [`ClipRefusal::NotWanted`]. Anything that is held to write (a queue, a lock) and could keep a
    /// call from ending must be bounded, because the link keeps the device's slot until the call returns.
    fn put(
        &self,
        from_name: &str,
        clip: ClipContent,
        origin: ClipOrigin,
        wanted: &Wanted,
    ) -> std::result::Result<(), ClipRefusal>;
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod store_tests;
