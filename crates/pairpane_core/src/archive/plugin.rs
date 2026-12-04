//! Archives that a plugin reads. The plugin is a WebAssembly module the app runs elsewhere (this crate knows nothing of
//! WebAssembly): what it offers is the two traits here, [`ArchivePlugin`] and [`PluginSession`], and an [`Input`] that
//! carries one.
//!
//! The whole file is handed to the plugin, so an archive over [`MAX_PLUGIN_ARCHIVE`] is refused before a byte of it is read.
//! The file is read only when the plugin asks for it ([`ArchivePlugin::open`]), after it has found that it may run.
//! The plugin lists the entries ([`ArchivePlugin::open`]) and then serves the data of one entry at a time
//! ([`PluginSession::read`]). Every listing and every extraction asks again for the listing: what an index was made from
//! may not be what the plugin says now (or the plugin may have changed), so an extraction whose second listing differs
//! from its index, in the count or in the kind or size of a wanted entry, is refused.
//!
//! The plugin's work is stopped through a flag it holds as an `Arc` (it runs on its own), while an operation here holds a
//! `&AtomicBool`: [`mirrored`] bridges them for the length of one listing or one extraction.

use std::io::{self, Cursor};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, Thread};
use std::time::Duration;

use crate::model::PluginRef;
use crate::view::refusal;

use super::entries::{Declared, EntrySource, EntryType, Failing, Flow, Place, Record, Visit};
use super::error::{check, unsupported};
use super::file::ReadAt;
use super::index::ArchiveIndex;
use super::open::Input;

/// The biggest archive a plugin is given, in bytes. A bigger file is refused before it is read.
pub const MAX_PLUGIN_ARCHIVE: u64 = 64 * 1024 * 1024;

/// How much of the file is read between two looks at the cancel flag.
const PIECE: usize = 4 * 1024 * 1024;

/// How often the flag of an operation is copied for a plugin.
const WATCH_EVERY: Duration = Duration::from_millis(10);

/// The reading of the whole file that [`ArchivePlugin::open`] is given.
pub type ReadFile<'a> = dyn FnMut() -> io::Result<Vec<u8>> + 'a;

/// What starting a session comes to: the session that reads, and the entries it listed.
pub type Opened = io::Result<(Box<dyn PluginSession>, Vec<PluginEntry>)>;

/// One entry as a plugin lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginEntry {
    /// The path as the plugin wrote it; [`super::normalize`] decides what becomes of it, as for every format.
    pub path: String,
    pub dir: bool,
    /// The size of the content; for a folder, 0.
    pub size: u64,
    /// Last modification, in milliseconds since the Unix epoch.
    pub modified: Option<i64>,
}

/// A plugin that reads an archive format. It is shared by every operation that uses it, so it holds no state of one.
pub trait ArchivePlugin: Send + Sync {
    /// The plugin as the user turned it on: an index made through it remembers this ([`ArchiveIndex::plugin`]).
    fn plugin(&self) -> &PluginRef;

    /// Lists the archive `name` and keeps it for the reads of the returned session. The whole content of the archive is
    /// not handed over: `data` reads it (once, whole; it is called at most once), and the plugin decides when. It does so
    /// only after it has found that it may run at all (that it is turned on, and that no other archive is being read), so
    /// an archive that is refused is refused without a byte of the file being read. `cancel` is raised when the operation
    /// is cancelled; the plugin stops with an `Interrupted` error. An archive it cannot read is an error whose text is
    /// fixed and holds no path.
    fn open(&self, name: &str, data: &mut ReadFile<'_>, cancel: &Arc<AtomicBool>) -> Opened;
}

/// The data of one archive that [`ArchivePlugin::open`] listed.
pub trait PluginSession {
    /// The whole content of the entry at `ordinal` of the listing (the position in the list `open` returned). An error
    /// is that of this entry; the session goes on unless the plugin ended it.
    ///
    /// Two kinds of error end the session, and an extraction stops with that error instead of going on to the next entry:
    /// `Interrupted` (a cancel, or the app is exiting) and `PermissionDenied` (the plugin may not run any more: it was
    /// turned off or replaced; the text says which). No other kind is used for that.
    fn read(&mut self, ordinal: u32) -> io::Result<Vec<u8>>;
}

/// The error of an archive that is read here without the plugin that would read it.
fn unavailable() -> io::Error {
    unsupported("this archive cannot be read here")
}

/// Whether the error of a read ends the session (see [`PluginSession::read`]).
fn ends_session(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::Interrupted | io::ErrorKind::PermissionDenied
    )
}

/// The error of a plugin that lists an archive differently the second time.
fn differs() -> io::Error {
    refusal(
        io::ErrorKind::InvalidData,
        "the plugin listed the archive differently; open it again",
    )
}

/// Ends the watcher of [`mirrored`] when it goes out of scope, so a panic of the work does not leave the scope waiting.
struct Release<'a> {
    done: &'a AtomicBool,
    watcher: Thread,
}

impl Drop for Release<'_> {
    fn drop(&mut self) {
        self.done.store(true, Ordering::Release);
        self.watcher.unpark();
    }
}

/// Runs `work` with an `Arc` flag that follows `cancel`: one thread copies the flag every 10 ms until `work` returns.
/// A plugin takes the `Arc` (see [`ArchivePlugin::open`]) and so sees a cancel within about that time.
pub fn mirrored<R>(cancel: &AtomicBool, work: impl FnOnce(&Arc<AtomicBool>) -> R) -> R {
    let mirror = Arc::new(AtomicBool::new(cancel.load(Ordering::Relaxed)));
    let done = AtomicBool::new(false);

    thread::scope(|scope| {
        let watcher = scope.spawn(|| {
            while !done.load(Ordering::Acquire) {
                mirror.store(cancel.load(Ordering::Relaxed), Ordering::Relaxed);
                thread::park_timeout(WATCH_EVERY);
            }
        });
        let _release = Release {
            done: &done,
            watcher: watcher.thread().clone(),
        };

        work(&mirror)
    })
}

/// The name the plugin is told: the last part of the archive's path, empty without a path.
fn archive_name(input: &Input<'_>) -> String {
    input
        .path
        .and_then(|path| path.file_name())
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The whole file, read in pieces of [`PIECE`] bytes so a raised `cancel` is seen between them. A file over
/// [`MAX_PLUGIN_ARCHIVE`] is refused unread, and so is one that grows past it while it is read.
fn read_whole(file: &dyn ReadAt, cancel: &AtomicBool) -> io::Result<Vec<u8>> {
    let too_big = || refusal(io::ErrorKind::InvalidData, "the archive is too big for the plugin");
    let size = file.size()?;

    if size > MAX_PLUGIN_ARCHIVE {
        return Err(too_big());
    }

    let mut data = Vec::with_capacity(usize::try_from(size).unwrap_or(0));

    loop {
        check(cancel)?;

        let piece = file.read_chunk(data.len() as u64, PIECE)?;

        if piece.is_empty() {
            return Ok(data);
        }

        if (data.len() + piece.len()) as u64 > MAX_PLUGIN_ARCHIVE {
            return Err(too_big());
        }

        data.extend_from_slice(&piece);
    }
}

/// Has the plugin list the archive; it has the file read when it is ready for it (see [`ArchivePlugin::open`]).
fn list(plugin: &dyn ArchivePlugin, input: &Input<'_>, cancel: &AtomicBool, mirror: &Arc<AtomicBool>) -> Opened {
    plugin.open(&archive_name(input), &mut || read_whole(input.file, cancel), mirror)
}

/// What [`super::records`] does for a plugin archive: the plugin lists the archive and each entry is visited in the
/// order of the list. Nothing is ever cut: the plugin's own limits are its limits.
pub(super) fn records(
    input: &Input<'_>,
    cancel: &AtomicBool,
    visit: &mut dyn FnMut(Record) -> Flow,
) -> io::Result<bool> {
    let plugin = input.plugin.ok_or_else(unavailable)?;
    let (_, entries) = mirrored(cancel, |mirror| list(plugin, input, cancel, mirror))?;

    for (position, entry) in entries.into_iter().enumerate() {
        let record = Record {
            name: entry.path,
            kind: if entry.dir { EntryType::Dir } else { EntryType::File },
            size: entry.size,
            modified: entry.modified,
            mode: None,
            link: None,
            encrypted: false,
            place: Place::Plugin(u32::try_from(position).map_err(|_| differs())?),
        };

        if visit(record) == Flow::Stop {
            break;
        }
    }

    Ok(false)
}

/// What [`super::open_source`] does for a plugin archive.
pub(super) fn open_source<'a>(
    index: &'a ArchiveIndex,
    input: &Input<'a>,
    cancel: &'a AtomicBool,
) -> io::Result<Box<dyn EntrySource + 'a>> {
    let plugin = input.plugin.ok_or_else(unavailable)?;

    Ok(Box::new(PluginSource {
        index,
        input: *input,
        plugin,
        cancel,
    }))
}

/// Extracts from an archive a plugin reads.
struct PluginSource<'a> {
    index: &'a ArchiveIndex,
    input: Input<'a>,
    plugin: &'a dyn ArchivePlugin,
    cancel: &'a AtomicBool,
}

impl PluginSource<'_> {
    /// Whether the plugin's second listing is the one the index was made from, as far as `wanted` goes: the same count,
    /// and for each wanted entry the same kind and size.
    fn check(&self, listed: &[PluginEntry], wanted: &[u32]) -> io::Result<()> {
        if self.index.plugin() != Some(self.plugin.plugin()) || listed.len() != self.index.entries().len() {
            return Err(differs());
        }

        for ordinal in wanted {
            let entry = self.index.entries().get(*ordinal as usize).ok_or_else(differs)?;
            let found = listed.get(*ordinal as usize).ok_or_else(differs)?;

            if (found.dir, found.size) != (entry.kind == EntryType::Dir, entry.size) {
                return Err(differs());
            }
        }

        Ok(())
    }
}

impl EntrySource for PluginSource<'_> {
    fn extract(&mut self, wanted: &[u32], visit: &mut Visit<'_>) -> io::Result<()> {
        if wanted.is_empty() {
            return Ok(());
        }

        mirrored(self.cancel, |mirror| {
            let (mut session, listed) = list(self.plugin, &self.input, self.cancel, mirror)?;
            self.check(&listed, wanted)?;
            drop(listed);

            for ordinal in wanted {
                check(self.cancel)?;

                let entry = self.index.entries().get(*ordinal as usize).ok_or_else(differs)?;
                let Place::Plugin(inside) = entry.place else {
                    return Err(differs());
                };

                let flow = if entry.kind == EntryType::Dir {
                    visit(entry, &mut io::empty())?
                } else {
                    match session.read(inside) {
                        Ok(data) => visit(entry, &mut Declared::new(Cursor::new(data), entry.size))?,
                        // A cancel, or a plugin that may not run any more, ends the extraction (see [`PluginSession::read`]);
                        // any other failure is this entry's, and the next one is tried.
                        Err(error) if ends_session(&error) => return Err(error),
                        Err(error) => visit(entry, &mut Failing(Some(error)))?,
                    }
                };

                if flow == Flow::Stop {
                    break;
                }
            }

            Ok(())
        })
    }
}
