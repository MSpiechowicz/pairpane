//! A clipboard that holds what a test puts in it and records what is written, in place of the system's, and a record of what
//! the user was told.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use pairpane_core::model::ClipKind;
use pairpane_core::view::thumb::Picture;

use super::announce::Announce;
use super::backend::{Backend, Concealment, Failure, FileList, Keyed};
use super::echo;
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
    /// The paths of the files on the clipboard (`files` says they are there; `copy_files` sets both), and how many more entries it
    /// lists that are not files of this computer. `files` with no paths is a clipboard that says it has files (`has_files`) and
    /// lists none (`files`): files that were there at one look and were gone at the next, which a test sets on purpose.
    pub paths: Vec<PathBuf>,
    pub elsewhere: usize,
    /// Every operation fails with this, when it is set.
    pub broken: Option<Failure>,
    /// How long a write takes.
    pub slow: Duration,
    /// A write that begins waits while this is set, as long as the test likes (it takes `slow` after that).
    pub held: bool,
    /// How many writes have begun (checked the clipboard and are taking their time).
    pub begun: usize,
    /// How long a read of text, and of a picture, takes (a large picture is slow to read).
    pub slow_read: Duration,
    pub written: Vec<Written>,
    /// Whether each of `written` was kept out of the history of clipboards, in the same order.
    pub hidden: Vec<bool>,
    /// The change number, for a system that has one (none: the content is hashed instead). It grows with every write and
    /// with a copy of the user's (`copy_*`) when it is set.
    pub token: Option<u64>,
    /// What the content is marked as.
    pub concealment: Concealment,
    /// How many times each question was asked of the clipboard: a watch must ask little, and read nothing it need not.
    pub probes: usize,
    pub concealment_checks: usize,
    pub reads: usize,
    pub image_keys: usize,
    pub html_keys: usize,
    /// How many times the content was taken whole by the library (a look for files starts every take).
    pub takes: usize,
    /// How many times a picture was read (decoded) by the library.
    pub decodes: usize,
    /// A read of text finds the clipboard changed right after it (the user copied while it was read).
    pub change_while_reading: bool,
    /// The PNG of a picture is over what the sync sends, as a system that has no change number tells before it is decoded.
    pub png_over: bool,
    /// What the user copies in the middle of a look at the clipboard, at the given read of text or picture (counting from 1).
    pub copy_during: Option<CopyDuring>,
    /// A mark of a secret is put on what the clipboard holds, as the given read of text (counting from 1) is made, and the
    /// change number does not move (the program that copies marks it in a separate step).
    pub mark_during: Option<usize>,
    /// What the user copies after the clipboard was keyed and before the library takes it (as a take begins), as this says.
    pub swap_on_take: Option<Swap>,
}

/// What the user copies in the middle of a look, as a change of the state of the clipboard.
pub type Swap = Box<dyn FnOnce(&mut State) + Send>;

/// The user copies `text` as the `read`-th read of the clipboard is made: it finds that text, marked as `concealment`.
#[derive(Debug, Clone)]
pub struct CopyDuring {
    pub read: usize,
    pub text: String,
    pub concealment: Concealment,
}

impl State {
    /// Applies what the user copies in the middle of a look, when this is the read it comes at.
    fn copied_during_read(&mut self) {
        if self.mark_during.take_if(|read| *read == self.reads).is_some() {
            self.concealment = Concealment::Concealed;
        }
        let Some(copy) = self.copy_during.take_if(|copy| copy.read == self.reads) else {
            return;
        };

        (self.text, self.html, self.image, self.files) = (Some(copy.text), None, None, false);
        self.paths.clear();
        self.concealment = copy.concealment;
        self.token = self.token.map(|token| token + 1);
    }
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

    /// A clipboard of a system that has a change number.
    pub fn numbered() -> Self {
        let fake = Self::default();
        fake.state().token = Some(1);

        fake
    }

    /// The user copied `text`: it replaces what is on the clipboard and the change number grows.
    pub fn copy_text(&self, text: &str) {
        let mut state = self.state();
        (state.text, state.html, state.image, state.files) = (Some(text.to_owned()), None, None, false);
        state.paths.clear();
        state.token = state.token.map(|token| token + 1);
    }

    /// The user copied files: the clipboard holds them (and their paths as text, as a file manager puts them) and the change
    /// number grows.
    pub fn copy_files(&self, paths: &[PathBuf]) {
        let mut state = self.state();
        let names: Vec<_> = paths.iter().map(|path| path.display().to_string()).collect();
        (state.text, state.html, state.image, state.files) = (Some(names.join("\n")), None, None, true);
        state.paths = paths.to_vec();
        state.token = state.token.map(|token| token + 1);
    }

    /// The user copied a picture.
    pub fn copy_image(&self, picture: Picture) {
        let mut state = self.state();
        (state.text, state.html, state.image, state.files) = (None, None, Some(picture), false);
        state.paths.clear();
        state.token = state.token.map(|token| token + 1);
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

    /// A write on `thread`, made on a thread of its own, which takes as long as `slow` says (and `held`); it is returned
    /// once the clipboard thread is busy with it.
    pub fn start_slow_write(&self, thread: &Arc<ClipboardThread>) -> std::thread::JoinHandle<Result<(), Failure>> {
        let before = self.state().begun;
        let thread = Arc::clone(thread);
        let writing = std::thread::spawn(move || thread.run(|clipboard| clipboard.set_text("slow", false)));
        assert!(until(|| self.state().begun > before), "the slow write began");

        writing
    }

    fn check(&self) -> Result<(), Failure> {
        self.state().broken.map_or(Ok(()), Err)
    }

    /// A write: it takes its time, then replaces what the clipboard holds with `written` alone, as a real clipboard does.
    fn write(&self, written: Written, concealed: bool) -> Result<(), Failure> {
        self.check()?;
        self.state().begun += 1;
        assert!(until(|| !self.state().held), "the write was let go");
        let slow = self.state().slow;
        std::thread::sleep(slow);

        let mut state = self.state();
        (state.text, state.html, state.image, state.files) = (None, None, None, false);
        state.paths.clear();
        match &written {
            Written::Text(text) => state.text = Some(text.clone()),
            Written::Html { html, alt } => (state.html, state.text) = (Some(html.clone()), alt.clone()),
            Written::Image(picture) => state.image = Some(picture.clone()),
        }
        state.written.push(written);
        state.hidden.push(concealed);
        state.token = state.token.map(|token| token + 1);

        Ok(())
    }
}

impl Backend for Fake {
    fn text(&mut self) -> Result<Option<String>, Failure> {
        self.check()?;
        let slow = self.state().slow_read;
        std::thread::sleep(slow);

        let mut state = self.state();
        state.reads += 1;
        state.copied_during_read();
        let text = state.text.clone();
        if state.change_while_reading {
            state.token = state.token.map(|token| token + 1);
        }

        Ok(text)
    }

    fn html(&mut self) -> Result<Option<String>, Failure> {
        self.check()?;

        Ok(self.state().html.clone())
    }

    fn image(&mut self) -> Result<Option<Picture>, Failure> {
        self.check()?;
        let slow = self.state().slow_read;
        std::thread::sleep(slow);
        let mut state = self.state();
        (state.reads, state.decodes) = (state.reads + 1, state.decodes + 1);

        Ok(state.image.clone())
    }

    fn has_files(&mut self) -> Result<bool, Failure> {
        self.check()?;
        let swap = self.state().swap_on_take.take();
        if let Some(swap) = swap {
            swap(&mut self.state());
        }
        self.state().takes += 1;

        Ok(self.state().files)
    }

    fn files(&mut self) -> Result<Option<FileList>, Failure> {
        self.check()?;
        let state = self.state();
        if !state.files || state.paths.is_empty() {
            return Ok(None);
        }

        Ok(Some(FileList {
            paths: state.paths.clone(),
            elsewhere: state.elsewhere,
        }))
    }

    fn probe(&mut self) -> Result<Option<u64>, Failure> {
        self.check()?;
        let mut state = self.state();
        state.probes += 1;

        Ok(state.token)
    }

    fn concealed(&mut self) -> Concealment {
        let mut state = self.state();
        state.concealment_checks += 1;

        state.concealment
    }

    fn text_key(&mut self) -> Result<Option<Keyed>, Failure> {
        self.check()?;
        let mut state = self.state();
        state.reads += 1;
        state.copied_during_read();

        Ok(state
            .text
            .as_ref()
            .filter(|text| !text.is_empty())
            .map(|text| Keyed::of_text(text)))
    }

    fn image_key(&mut self) -> Result<Option<Keyed>, Failure> {
        self.check()?;
        let mut state = self.state();
        state.image_keys += 1;
        if state.token.is_some() {
            return Ok(None);
        }

        let over = state.png_over;

        Ok(state.image.as_ref().map(|picture| Keyed {
            hash: echo::picture(picture),
            over,
            bytes: u64::try_from(picture.rgba.len()).unwrap_or(u64::MAX),
        }))
    }

    fn html_key(&mut self) -> Result<Option<Keyed>, Failure> {
        self.check()?;
        let mut state = self.state();
        state.html_keys += 1;
        if state.token.is_some() {
            return Ok(None);
        }

        Ok(state
            .html
            .as_ref()
            .filter(|html| !html.is_empty())
            .map(|html| Keyed::of_text(html)))
    }

    fn set_text(&mut self, text: &str, concealed: bool) -> Result<(), Failure> {
        self.write(Written::Text(text.to_owned()), concealed)
    }

    fn set_html(&mut self, html: &str, alt: Option<&str>, concealed: bool) -> Result<(), Failure> {
        self.write(
            Written::Html {
                html: html.to_owned(),
                alt: alt.map(str::to_owned),
            },
            concealed,
        )
    }

    fn set_image(&mut self, picture: Picture, concealed: bool) -> Result<(), Failure> {
        self.write(Written::Image(picture), concealed)
    }
}

/// Waits (up to ten seconds) until `done` is true.
pub fn until(done: impl Fn() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(10);
    while Instant::now() < end {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }

    false
}

/// What the user was told of clipboards that came in and of the questions, in place of a window or a notification.
#[derive(Default)]
pub struct Told {
    received: Mutex<Vec<(String, ClipKind)>>,
    asked: Mutex<Vec<Asked>>,
    gone: Mutex<Vec<u64>>,
}

/// A question about a large clipboard, as the user was told it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asked {
    pub id: u64,
    pub content: ClipKind,
    pub bytes: u64,
    pub devices: Vec<String>,
}

impl Told {
    pub fn all(&self) -> Vec<(String, ClipKind)> {
        self.received.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// The questions that were asked.
    pub fn asked(&self) -> Vec<Asked> {
        self.asked.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// The questions that were told to be moot, by id.
    pub fn gone(&self) -> Vec<u64> {
        self.gone.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

impl Announce for Told {
    fn received(&self, device: &str, content: ClipKind) {
        self.received
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((device.to_owned(), content));
    }

    fn asked(&self, id: u64, content: ClipKind, bytes: u64, devices: &[String]) {
        self.asked.lock().unwrap_or_else(PoisonError::into_inner).push(Asked {
            id,
            content,
            bytes,
            devices: devices.to_vec(),
        });
    }

    fn ask_gone(&self, id: u64) {
        self.gone.lock().unwrap_or_else(PoisonError::into_inner).push(id);
    }
}
