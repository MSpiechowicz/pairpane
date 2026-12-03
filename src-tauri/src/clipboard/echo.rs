//! Telling what this computer put on its own clipboard from what the user copied, so a clipboard that came from a device is
//! never sent on: it would reach the device it came from again (two computers sending one clipboard to each other for
//! ever), or a third one (a chain). Two means, which the sink records right after it wrote, on the clipboard thread (the
//! thread that also watches, so the watch cannot look in between):
//!
//! - the change number the clipboard had after the write, where the system has one: a clipboard that has it is the one that
//!   was put there, and is not even read;
//! - a fingerprint of what was written, in a short ring: a clipboard that has the same content (where the system has no
//!   change number, or the number did not match) is not sent either.
//!
//! A fingerprint is a 64-bit hash that is kept in memory only; it is not the content and cannot give it back.

use std::collections::VecDeque;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::{Mutex, PoisonError};

use pairpane_core::view::thumb::Picture;

use super::read::Taken;

/// How many received fingerprints are kept.
const RING: usize = 8;

/// A fingerprint of a text.
pub fn text(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    (0u8, text).hash(&mut hasher);

    hasher.finish()
}

/// A fingerprint of formatted text and its plain text.
pub fn html(html: &str, alt: Option<&str>) -> u64 {
    let mut hasher = DefaultHasher::new();
    (1u8, html, alt).hash(&mut hasher);

    hasher.finish()
}

/// A fingerprint of a picture: its sides and its pixels.
pub fn picture(picture: &Picture) -> u64 {
    let mut hasher = DefaultHasher::new();
    (2u8, picture.width, picture.height).hash(&mut hasher);
    hasher.write(&picture.rgba);

    hasher.finish()
}

/// A fingerprint of what was taken off the clipboard.
pub fn of_taken(taken: &Taken) -> u64 {
    match taken {
        Taken::Text(value) => text(value),
        Taken::Html { html: value, alt } => html(value, alt.as_deref()),
        Taken::Image(value) => picture(value),
    }
}

#[derive(Default)]
struct Recorded {
    token: Option<u64>,
    ring: VecDeque<u64>,
}

/// What the sink wrote, as far as the watch needs to know.
#[derive(Default)]
pub struct Echo(Mutex<Recorded>);

impl Echo {
    /// Notes that a clipboard with `fingerprint` was written and that the clipboard had `token` after it.
    pub fn record(&self, fingerprint: u64, token: Option<u64>) {
        let mut recorded = self.0.lock().unwrap_or_else(PoisonError::into_inner);

        recorded.token = token;
        if recorded.ring.len() == RING {
            recorded.ring.pop_front();
        }
        recorded.ring.push_back(fingerprint);
    }

    /// Whether the clipboard with this change number is the one that was written last.
    pub fn is_token(&self, token: u64) -> bool {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).token == Some(token)
    }

    /// Whether a clipboard with this fingerprint was written lately.
    pub fn contains(&self, fingerprint: u64) -> bool {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .ring
            .contains(&fingerprint)
    }
}
