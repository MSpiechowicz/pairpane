//! What the clipboard thread drives: the system clipboard, as plain data in and out. The real one is [`System`] (the
//! `arboard` crate); the tests have a fake (`fake.rs`), so what is read and what is set is tried without a desktop.

use std::borrow::Cow;
use std::path::PathBuf;

use arboard::{Clipboard, Error, ImageData, Set};
use pairpane_core::view::thumb::Picture;

use super::echo;
use super::hints::Hints;

/// The most bytes of text that a look at the clipboard (for a system with no change number) reads: the cap of the link, and
/// one byte more tells it is over (what is over is not read whole, and not synced).
pub const TEXT_CAP: u64 = 16 * 1024 * 1024;

/// What is known of the content of a system that has no change number, found by reading it up to a cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Keyed {
    /// A hash of the content: the fingerprint (see `echo.rs`) of a text; of the bytes of a PNG for a picture.
    pub hash: u64,
    /// The content is over the most that is read for the sync (see [`TEXT_CAP`] and `watch::MAX_PNG`): `hash` is of its first
    /// bytes, and it is not synced.
    pub over: bool,
    /// How many bytes were read (at most the cap and one byte more), which a watch uses to look at a large content less often.
    pub bytes: u64,
}

impl Keyed {
    /// The key of a text that was read whole.
    pub fn of_text(text: &str) -> Self {
        let bytes = u64::try_from(text.len()).unwrap_or(u64::MAX);

        Self {
            hash: echo::text(text),
            over: bytes > TEXT_CAP,
            bytes,
        }
    }
}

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

/// Whether the content on the clipboard is marked as a secret by the program that copied it (see `hints/mod.rs`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Concealment {
    /// Not marked. (Not every program marks what it copies: this does not say it is not a secret.)
    #[default]
    Plain,
    /// Marked as a secret.
    Concealed,
    /// The marks could not be read.
    Unknown,
}

impl Concealment {
    /// Whether the content may be read and synced without being asked: only what is known not to be marked.
    pub fn is_plain(self) -> bool {
        self == Self::Plain
    }
}

/// The files that are on the clipboard: the paths a file manager copied, as the library reads them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileList {
    /// The paths, in the order the clipboard lists them.
    pub paths: Vec<PathBuf>,
    /// How many entries the clipboard lists that are not among `paths` (they are not files on this computer: an address of
    /// another host, or another kind of address). Only Linux can tell (it reads the list of addresses beside the library);
    /// elsewhere it is 0.
    pub elsewhere: usize,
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

    /// The files on the clipboard (and not their names as text), as the library reads them; `None` for none. Not asked by the
    /// watch, which only looks whether there are any ([`Backend::has_files`]): files are not synced.
    fn files(&mut self) -> Result<Option<FileList>, Failure>;

    /// The number that changes with every copy, where the system has one (`None` where it has not), asked without reading
    /// the content.
    fn probe(&mut self) -> Result<Option<u64>, Failure>;

    /// Whether the content is marked as a secret. Asked without reading the content.
    fn concealed(&mut self) -> Concealment;

    /// Where the system has no change number: the text on the clipboard as [`Keyed`], for a system that reads it raw up to
    /// [`TEXT_CAP`] (Linux: Wayland, within a deadline, and X11, asked of the owner), else read as `text` reads it; `None` for
    /// no text. Not asked where there is a change number.
    fn text_key(&mut self) -> Result<Option<Keyed>, Failure>;

    /// Where the system has no change number: the PNG that a picture on the clipboard is offered as, hashed as it is read (up
    /// to what the sync sends, within a deadline) and not decoded; `None` for no picture, or where there is a change number.
    fn image_key(&mut self) -> Result<Option<Keyed>, Failure>;

    /// Where the system has no change number: the formatted text (HTML) on the clipboard, hashed as it is read (up to
    /// [`TEXT_CAP`] and within a deadline) and not handed over; `None` for none, or where there is a change number or no raw
    /// read (it is then not found, and so not synced when there is no text beside it).
    fn html_key(&mut self) -> Result<Option<Keyed>, Failure>;

    /// Makes `text` the clipboard. A `concealed` content is kept out of the history of clipboards, where the system has one.
    fn set_text(&mut self, text: &str, concealed: bool) -> Result<(), Failure>;

    /// Makes `html` the clipboard, with `alt` as its plain text for the programs that do not paste formatting.
    fn set_html(&mut self, html: &str, alt: Option<&str>, concealed: bool) -> Result<(), Failure>;

    /// Makes `picture` the clipboard.
    fn set_image(&mut self, picture: Picture, concealed: bool) -> Result<(), Failure>;
}

/// The system clipboard through `arboard`. It is opened once and kept, because on X11 and Wayland what was put on the
/// clipboard is served by the program that put it there, for as long as the [`Clipboard`] lives (the app lives on in the
/// tray with its window closed, and what was received must stay pasteable).
pub struct System {
    clipboard: Clipboard,
    hints: Hints,
}

impl System {
    /// Opens the clipboard of the system.
    pub fn open() -> Result<Box<dyn Backend>, Failure> {
        match Clipboard::new() {
            Ok(clipboard) => Ok(Box::new(Self {
                clipboard,
                hints: Hints::default(),
            })),
            Err(_) => {
                tracing::debug!("the system clipboard could not be opened");

                Err(Failure::Unavailable)
            }
        }
    }
}

impl System {
    /// How many entries the clipboard lists beyond the `read` paths the library found in it. The library keeps only the
    /// `file://` addresses of this computer, so a list that names more is one that has something else in it (a file of
    /// another host); that is told on Linux, where the list is read raw. Elsewhere the library's answer is all there is.
    #[cfg(target_os = "linux")]
    fn listed_elsewhere(&mut self, read: usize) -> usize {
        self.hints
            .uri_list()
            .map_or(0, |list| super::uris::count_entries(&list).saturating_sub(read))
    }

    #[cfg(not(target_os = "linux"))]
    fn listed_elsewhere(&mut self, _read: usize) -> usize {
        0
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
        present(self.clipboard.get().text())
    }

    fn html(&mut self) -> Result<Option<String>, Failure> {
        present(self.clipboard.get().html())
    }

    fn image(&mut self) -> Result<Option<Picture>, Failure> {
        let Some(image) = present(self.clipboard.get().image())? else {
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
        Ok(present(self.clipboard.get().file_list())?.is_some_and(|files| !files.is_empty()))
    }

    fn files(&mut self) -> Result<Option<FileList>, Failure> {
        let Some(paths) = present(self.clipboard.get().file_list())?.filter(|paths| !paths.is_empty()) else {
            return Ok(None);
        };

        Ok(Some(FileList {
            elsewhere: self.listed_elsewhere(paths.len()),
            paths,
        }))
    }

    fn probe(&mut self) -> Result<Option<u64>, Failure> {
        self.hints.token()
    }

    fn concealed(&mut self) -> Concealment {
        self.hints.concealment()
    }

    fn text_key(&mut self) -> Result<Option<Keyed>, Failure> {
        if self.hints.reads_raw()? {
            return self.hints.text_key();
        }

        // Read as it is for the app, whole: not Linux, and a system that is not Linux has a change number in practice (only a
        // Windows that has no sequence number gets here), so this is not asked there.
        Ok(self
            .text()?
            .filter(|text| !text.is_empty())
            .map(|text| Keyed::of_text(&text)))
    }

    fn image_key(&mut self) -> Result<Option<Keyed>, Failure> {
        self.hints.image_key()
    }

    fn html_key(&mut self) -> Result<Option<Keyed>, Failure> {
        self.hints.html_key()
    }

    fn set_text(&mut self, text: &str, concealed: bool) -> Result<(), Failure> {
        written(hidden(self.clipboard.set(), concealed).text(text))
    }

    fn set_html(&mut self, html: &str, alt: Option<&str>, concealed: bool) -> Result<(), Failure> {
        written(hidden(self.clipboard.set(), concealed).html(html, alt))
    }

    fn set_image(&mut self, picture: Picture, concealed: bool) -> Result<(), Failure> {
        let (Ok(width), Ok(height)) = (usize::try_from(picture.width), usize::try_from(picture.height)) else {
            return Err(Failure::Failed);
        };

        written(hidden(self.clipboard.set(), concealed).image(ImageData {
            width,
            height,
            bytes: Cow::Owned(picture.rgba),
        }))
    }
}

/// `set`, kept out of the history of clipboards when `concealed`: the call each system of `arboard` has for it. On Windows
/// it is the one that keeps the content out of the history and the cloud clipboard both (`exclude_from_monitoring`); on
/// macOS it is the community's concealed type, and on Linux the KDE hint, which Klipper and the managers that follow it
/// honour.
#[cfg(target_os = "linux")]
fn hidden(set: Set<'_>, concealed: bool) -> Set<'_> {
    use arboard::SetExtLinux;

    if concealed { set.exclude_from_history() } else { set }
}

#[cfg(windows)]
fn hidden(set: Set<'_>, concealed: bool) -> Set<'_> {
    use arboard::SetExtWindows;

    if concealed { set.exclude_from_monitoring() } else { set }
}

#[cfg(target_os = "macos")]
fn hidden(set: Set<'_>, concealed: bool) -> Set<'_> {
    use arboard::SetExtApple;

    if concealed { set.exclude_from_history() } else { set }
}

/// Another system has no such call.
#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
fn hidden(set: Set<'_>, _concealed: bool) -> Set<'_> {
    set
}
