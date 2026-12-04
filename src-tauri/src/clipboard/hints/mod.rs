//! What the clipboard says about itself, which `arboard` does not tell: a number that changes with every copy (so a change
//! is found without reading the content), and whether the content is marked as a secret by the program that copied it
//! (a password manager). The clipboard kept in step with a device needs both: it reads the content only when the number
//! changed, and never when it is marked. Each system answers with its own API, in its own file; `names.rs` holds the marks
//! and the rule, which is tried on every system.
//!
//! - Windows: the sequence number and the registered formats of the clipboard (`windows.rs`).
//! - macOS: the change count and the types of the general pasteboard (`macos.rs`).
//! - Linux: Wayland first (the types the compositor lists, no number; `wayland.rs`), and when there is no Wayland
//!   data-control, X11 (the owner, its time and its targets, asked of the owner; `x11.rs`), as `arboard` chooses.
//!
//! What cannot be found out is [`Concealment::Unknown`]; the one who asks decides what it means (nothing is synced, but
//! what the user sends by hand is sent as a secret).

pub mod names;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "linux")]
mod wayland;
#[cfg(windows)]
mod windows;
#[cfg(target_os = "linux")]
mod x11;

use super::backend::{Concealment, Failure, Keyed};

/// The system could not be asked (no compositor, no X server, no answer). Carries nothing: no text of the system reaches a
/// log.
/// Only Linux asks a system that can be out of reach this way (Windows and macOS answer through calls that cannot fail so).
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unreached;

#[cfg(target_os = "linux")]
impl<E: std::error::Error> From<E> for Unreached {
    fn from(_: E) -> Self {
        Self
    }
}

/// What the app asks of the system, kept for as long as the clipboard thread has its clipboard.
#[derive(Default)]
pub struct Hints {
    #[cfg(target_os = "linux")]
    session: Session,
}

/// Which of Wayland and X11 answers, decided at the first question and again after one that failed.
#[cfg(target_os = "linux")]
#[derive(Default)]
enum Session {
    #[default]
    Undecided,
    Wayland,
    X11(Box<x11::Reader>),
}

#[cfg(target_os = "linux")]
impl Hints {
    fn session(&mut self) -> Result<&mut Session, Unreached> {
        if matches!(self.session, Session::Undecided) {
            let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some() && wayland::mime_types().is_ok();
            self.session = if wayland {
                Session::Wayland
            } else {
                Session::X11(Box::new(x11::Reader::connect()?))
            };
        }

        Ok(&mut self.session)
    }

    /// The number of the last change of the clipboard; none where the system has no such number (Wayland, and an X11 owner
    /// that does not tell its time), and the content is then hashed.
    pub fn token(&mut self) -> Result<Option<u64>, Failure> {
        let token = match self.session().map_err(|_| Failure::Unavailable)? {
            Session::X11(reader) => reader.token(),
            _ => Ok(None),
        };

        token.map_err(|_| self.lost())
    }

    /// Whether the content is marked as a secret.
    pub fn concealment(&mut self) -> Concealment {
        let answer = match self.session() {
            Ok(Session::Wayland) => wayland::mime_types().map(|types| {
                if names::kde_hint_concealed(types) {
                    Concealment::Concealed
                } else {
                    Concealment::Plain
                }
            }),
            Ok(Session::X11(reader)) => reader.concealment(),
            _ => Err(Unreached),
        };

        answer.unwrap_or_else(|_| {
            self.lost();

            Concealment::Unknown
        })
    }

    /// Whether the text is read here, raw and capped ([`Hints::text_key`]): on Linux, on Wayland (no change number) and on X11
    /// (for an owner that tells no time). Elsewhere the app reads it by the clipboard library.
    pub fn reads_raw(&mut self) -> Result<bool, Failure> {
        self.session().map_err(|_| Failure::Unavailable)?;

        Ok(true)
    }

    /// The text of the clipboard as it is on offer, hashed, read up to [`super::backend::TEXT_CAP`] bytes (within a deadline
    /// on Wayland; on X11 the owner is waited for a moment, and a text that it gives in pieces is not read).
    pub fn text_key(&mut self) -> Result<Option<Keyed>, Failure> {
        let key = match self.session().map_err(|_| Failure::Unavailable)? {
            Session::Wayland => wayland::text_key(),
            Session::X11(reader) => reader.text_key(),
            Session::Undecided => Ok(None),
        };

        key.map_err(|_| self.lost())
    }

    /// A hash of the PNG of a picture that the clipboard offers, for the system that has no change number; none elsewhere.
    pub fn image_key(&mut self) -> Result<Option<Keyed>, Failure> {
        match self.session().map_err(|_| Failure::Unavailable)? {
            Session::Wayland => wayland::image_key().map_err(|_| self.lost()),
            _ => Ok(None),
        }
    }

    /// A hash of the formatted text that the clipboard offers, for the system that has no change number; none elsewhere.
    pub fn html_key(&mut self) -> Result<Option<Keyed>, Failure> {
        match self.session().map_err(|_| Failure::Unavailable)? {
            Session::Wayland => wayland::html_key().map_err(|_| self.lost()),
            _ => Ok(None),
        }
    }

    /// The list of addresses (`text/uri-list`) that the clipboard offers beside the files on it, read raw and capped, so the
    /// entries the library dropped can be counted (see `backend::FileList`); `None` for no list, a list that is over the cap or
    /// that the owner did not give in time, and a session that did not answer.
    pub fn uri_list(&mut self) -> Option<Vec<u8>> {
        let list = match self.session() {
            Ok(Session::Wayland) => wayland::uri_list(),
            Ok(Session::X11(reader)) => reader.uri_list(),
            _ => Err(Unreached),
        };

        list.unwrap_or_else(|_| {
            self.lost();

            None
        })
    }

    /// The session answered nothing: it is chosen again at the next question.
    fn lost(&mut self) -> Failure {
        self.session = Session::Undecided;

        Failure::Unavailable
    }
}

#[cfg(windows)]
impl Hints {
    pub fn token(&mut self) -> Result<Option<u64>, Failure> {
        Ok(windows::token())
    }

    pub fn concealment(&mut self) -> Concealment {
        windows::concealment()
    }
}

#[cfg(target_os = "macos")]
impl Hints {
    pub fn token(&mut self) -> Result<Option<u64>, Failure> {
        Ok(macos::token())
    }

    pub fn concealment(&mut self) -> Concealment {
        macos::concealment()
    }
}

/// Another system: nothing is known of the clipboard, so nothing is synced.
#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
impl Hints {
    pub fn token(&mut self) -> Result<Option<u64>, Failure> {
        Ok(None)
    }

    pub fn concealment(&mut self) -> Concealment {
        Concealment::Unknown
    }
}

/// Where the app reads the content by the clipboard library alone (every system but Linux): there is no raw read, so
/// nothing is found by hashing a picture's PNG, and the text is hashed as the library gives it.
#[cfg(not(target_os = "linux"))]
impl Hints {
    pub fn reads_raw(&mut self) -> Result<bool, Failure> {
        Ok(false)
    }

    pub fn text_key(&mut self) -> Result<Option<Keyed>, Failure> {
        Ok(None)
    }

    pub fn image_key(&mut self) -> Result<Option<Keyed>, Failure> {
        Ok(None)
    }

    pub fn html_key(&mut self) -> Result<Option<Keyed>, Failure> {
        Ok(None)
    }
}
