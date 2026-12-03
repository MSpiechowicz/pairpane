//! A clipboard that holds what a test puts in it and records what is written, in place of the system's, and a record of what
//! the user was told.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use pairpane_core::model::ClipKind;
use pairpane_core::view::thumb::Picture;

use super::announce::Announce;
use super::backend::{Backend, Failure};
use super::thread::ClipboardThread;

/// What was written to the fake clipboard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Written {
    Text(String),
    Html { html: String, alt: Option<String> },
    Image(Picture),
}

/// What the fake clipboard holds and what it was told.
#[derive(Default)]
pub struct State {
    pub text: Option<String>,
    pub html: Option<String>,
    pub image: Option<Picture>,
    pub files: bool,
    /// Every operation fails with this, when it is set.
    pub broken: Option<Failure>,
    /// How long a write takes.
    pub slow: Duration,
    /// How long a read of text, and of a picture, takes (a large picture is slow to read).
    pub slow_read: Duration,
    pub written: Vec<Written>,
}

/// The fake clipboard; a clone is the same clipboard, which is how a test looks at what the thread did.
#[derive(Clone, Default)]
pub struct Fake(Arc<Mutex<State>>);

impl Fake {
    pub fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn holding_text(text: &str) -> Self {
        let fake = Self::default();
        fake.state().text = Some(text.to_owned());

        fake
    }

    pub fn written(&self) -> Vec<Written> {
        self.state().written.clone()
    }

    /// A clipboard thread whose clipboard is this one.
    pub fn thread(&self) -> Arc<ClipboardThread> {
        let fake = self.clone();

        Arc::new(ClipboardThread::new(Arc::new(move || {
            Ok(Box::new(fake.clone()) as Box<dyn Backend>)
        })))
    }

    fn check(&self) -> Result<(), Failure> {
        self.state().broken.map_or(Ok(()), Err)
    }

    /// A write: it takes its time, then replaces what the clipboard holds with `written` alone, as a real clipboard does.
    fn write(&self, written: Written) -> Result<(), Failure> {
        self.check()?;
        let slow = self.state().slow;
        std::thread::sleep(slow);

        let mut state = self.state();
        (state.text, state.html, state.image, state.files) = (None, None, None, false);
        match &written {
            Written::Text(text) => state.text = Some(text.clone()),
            Written::Html { html, alt } => (state.html, state.text) = (Some(html.clone()), alt.clone()),
            Written::Image(picture) => state.image = Some(picture.clone()),
        }
        state.written.push(written);

        Ok(())
    }
}

impl Backend for Fake {
    fn text(&mut self) -> Result<Option<String>, Failure> {
        self.check()?;
        let slow = self.state().slow_read;
        std::thread::sleep(slow);

        Ok(self.state().text.clone())
    }

    fn html(&mut self) -> Result<Option<String>, Failure> {
        self.check()?;

        Ok(self.state().html.clone())
    }

    fn image(&mut self) -> Result<Option<Picture>, Failure> {
        self.check()?;
        let slow = self.state().slow_read;
        std::thread::sleep(slow);

        Ok(self.state().image.clone())
    }

    fn has_files(&mut self) -> Result<bool, Failure> {
        self.check()?;

        Ok(self.state().files)
    }

    fn set_text(&mut self, text: &str) -> Result<(), Failure> {
        self.write(Written::Text(text.to_owned()))
    }

    fn set_html(&mut self, html: &str, alt: Option<&str>) -> Result<(), Failure> {
        self.write(Written::Html {
            html: html.to_owned(),
            alt: alt.map(str::to_owned),
        })
    }

    fn set_image(&mut self, picture: Picture) -> Result<(), Failure> {
        self.write(Written::Image(picture))
    }
}

/// What the user was told of clipboards that came in, in place of a window or a notification.
#[derive(Default)]
pub struct Told(Mutex<Vec<(String, ClipKind)>>);

impl Told {
    pub fn all(&self) -> Vec<(String, ClipKind)> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

impl Announce for Told {
    fn received(&self, device: &str, content: ClipKind) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((device.to_owned(), content));
    }
}
