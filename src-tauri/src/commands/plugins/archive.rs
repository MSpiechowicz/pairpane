//! Archives that a plugin reads: the choice of the plugin for an archive's name ([`Plugins::archive_for`]) and the reader
//! that `pairpane_core::archive` is handed ([`ArchiveReader`]). What the archive code does with it (listing, extracting)
//! is in `pairpane_core::archive::plugin`; the plugin itself runs in `pairpane_plugins`.
//!
//! - The choice looks at the compiled plugins of the turned-on ones and nothing else, so it takes the lock of
//!   [`Shared::choice`](super::Shared) and never makes the engine ([`Shared::host`](super::Shared)): with no archive plugin
//!   turned on, an archive of a name that no built-in format owns is "not an archive", and no engine, no clock thread and no
//!   compiled code exist.
//! - A name that a built-in format owns is never given to a plugin. Of the plugins that declare an extension the name ends
//!   with, the one with the longest extension is chosen, and of equal ones the one with the lowest id (the rule the page
//!   uses, `pairpane_core::plugins::pick_by_extension`).
//! - The reader is only the choice: it remembers which plugin (id and hash) it was made for. Each session ([`ArchiveReader::open`])
//!   asks again whether that plugin is still turned on, with that hash, so one that was turned off or replaced since the
//!   index was made is refused with a fixed text.
//! - It is asked again before every read of a session: a plugin turned off (or replaced) while an extraction reads it ends
//!   that extraction with the same fixed text (`PermissionDenied`, see `PluginSession::read`), and its code is not entered
//!   again.
//! - One session runs at a time ([`ARCHIVE_THREADS`]): each holds the whole archive and what the plugin makes of it, so
//!   the place is taken when the session starts and given back when it ends. A session that finds it taken is refused
//!   (`a plugin is reading another archive; try again`).
//! - Every refusal is a fixed text with no path; what the plugin said is never passed on. A stop ([`Plugins::shut_down`], or
//!   the flag of the operation) is `Interrupted`. A listing the plugin could not make is `the plugin cannot read this
//!   archive`; an entry it could not read fails that entry alone (`the plugin cannot read this entry`).

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use pairpane_core::archive::{self, ArchivePlugin, Opened, PluginEntry, PluginSession, ReadFile};
use pairpane_core::model::{PluginKind, PluginRef};
use pairpane_core::plugins::pick_by_extension;
use pairpane_core::view::{passing_refusal, refusal, refusal_text};
use pairpane_plugins::{ArchiveEntry, ArchiveSession, Kind, RunError};

use super::{Plugins, lock};
use crate::commands::limit::Permit;

/// Archive sessions that run at once.
pub(in crate::commands) const ARCHIVE_THREADS: usize = 1;

/// The text of the refusal of a session that finds the place taken.
const BUSY: &str = "a plugin is reading another archive; try again";

/// The text of the refusal of an archive the plugin cannot list.
const CANNOT_READ_ARCHIVE: &str = "the plugin cannot read this archive";

/// The text of the refusal of an entry the plugin cannot read.
const CANNOT_READ_ENTRY: &str = "the plugin cannot read this entry";

/// The text of the refusal of an archive that is over what a plugin is handed.
const TOO_BIG: &str = "the archive is too big for the plugin";

impl Plugins {
    /// The reader of the archive plugin that is turned on and reads an archive called `name`, if there is one: none for a
    /// name that a built-in format owns, and none when no turned-on plugin declares an extension that `name` ends with. The
    /// engine is not made, whatever the answer (see the module).
    pub(in crate::commands) fn archive_for(&self, name: &str) -> Option<Arc<ArchiveReader>> {
        if archive::by_extension(name).is_some() {
            return None;
        }

        let choice = lock(&self.shared.choice);
        let candidates = choice
            .enabled
            .iter()
            .filter(|plugin| choice.lists(plugin))
            .filter_map(|plugin| match &choice.compiled.get(&plugin.hash)?.info().kind {
                Kind::Archive { extensions } => Some((plugin, extensions.as_slice())),
                Kind::Column { .. } | Kind::Viewer { .. } => None,
            });
        let (plugin, _) = pick_by_extension(candidates, name, |(plugin, extensions)| {
            (plugin.id.as_str(), *extensions)
        })?;

        Some(Arc::new(ArchiveReader {
            plugins: self.clone(),
            plugin: plugin.clone(),
        }))
    }

    /// Whether an archive session holds the place now: what the tests of a session that runs wait for.
    #[cfg(test)]
    pub(in crate::commands) fn archive_running(&self) -> bool {
        !self.shared.archive_reads.has_room(ARCHIVE_THREADS)
    }
}

/// An archive plugin chosen for an archive, as `pairpane_core::archive` reads it (see the module).
pub(in crate::commands) struct ArchiveReader {
    plugins: Plugins,
    plugin: PluginRef,
}

impl ArchivePlugin for ArchiveReader {
    fn plugin(&self) -> &PluginRef {
        &self.plugin
    }

    fn open(&self, name: &str, data: &mut ReadFile<'_>, cancel: &Arc<AtomicBool>) -> Opened {
        let shared = &self.plugins.shared;

        stopped(&shared.cancel)?;
        let found = shared
            .running_text(&self.plugin, PluginKind::Archive)
            .map_err(|text| refusal(io::ErrorKind::InvalidInput, text))?;
        let permit = shared
            .archive_reads
            .acquire(ARCHIVE_THREADS)
            .ok_or_else(|| passing_refusal(io::ErrorKind::WouldBlock, BUSY))?;

        // Only now, with the plugin allowed and the place taken, is the file read. The read can be slow, so whether the
        // plugin may still run is asked again before it is given the data: one turned off meanwhile is not entered.
        let data = data()?;
        stopped(&shared.cancel)?;
        shared
            .running_text(&self.plugin, PluginKind::Archive)
            .map_err(|text| refusal(io::ErrorKind::InvalidInput, text))?;
        let opened = found.open_archive(name, &data, cancel);
        drop(data);

        let (session, entries) = opened
            .map_err(|error| failed(error, CANNOT_READ_ARCHIVE))?
            .ok_or_else(|| refusal(io::ErrorKind::InvalidData, CANNOT_READ_ARCHIVE))?;
        let session = Session {
            inner: session,
            plugins: self.plugins.clone(),
            plugin: self.plugin.clone(),
            ended: None,
            _permit: permit,
        };

        Ok((Box::new(session), entries.into_iter().map(listed).collect()))
    }
}

/// One session: the plugin's warm instance and the place that it holds until it is dropped.
struct Session {
    inner: ArchiveSession,
    plugins: Plugins,
    /// The plugin as it was turned on when the session started: asked about before every read.
    plugin: PluginRef,
    /// Why the plugin may not run any more, once a read found that: every later read is refused the same way, even if the
    /// plugin is turned on again (this session ended; a new one asks again).
    ended: Option<&'static str>,
    _permit: Permit,
}

impl PluginSession for Session {
    fn read(&mut self, ordinal: u32) -> io::Result<Vec<u8>> {
        stopped(&self.plugins.shared.cancel)?;

        // A plugin that was turned off or replaced since ends the session (and the extraction that reads it), not just this
        // entry: its code must not run any more.
        if self.ended.is_none() {
            self.ended = self
                .plugins
                .shared
                .running_text(&self.plugin, PluginKind::Archive)
                .err();
        }

        if let Some(text) = self.ended {
            return Err(refusal(io::ErrorKind::PermissionDenied, text));
        }

        self.inner
            .read(ordinal)
            .map_err(|error| failed(error, CANNOT_READ_ENTRY))?
            .ok_or_else(|| refusal(io::ErrorKind::InvalidData, CANNOT_READ_ENTRY))
    }
}

/// `Interrupted` when the app is exiting.
fn stopped(cancel: &AtomicBool) -> io::Result<()> {
    if cancel.load(Ordering::Relaxed) {
        return Err(io::Error::from(io::ErrorKind::Interrupted));
    }

    Ok(())
}

fn listed(entry: ArchiveEntry) -> PluginEntry {
    PluginEntry {
        path: entry.path,
        dir: entry.dir,
        size: entry.size,
        modified: entry.modified,
    }
}

/// The error of a call that failed: a stop is `Interrupted`, every other failure has a fixed text, `otherwise` for the
/// failures that are only that the plugin could not do what was asked (a trap, or a kind of failure that this call cannot
/// have).
fn failed(error: RunError, otherwise: &'static str) -> io::Error {
    match error {
        RunError::Cancelled => io::Error::from(io::ErrorKind::Interrupted),
        RunError::InputTooBig => refusal(io::ErrorKind::InvalidInput, TOO_BIG),
        RunError::TimedOut
        | RunError::OutOfMemory
        | RunError::TooManyEntries
        | RunError::BadListing
        | RunError::EntryTooBig => refusal_text(io::ErrorKind::InvalidData, error.to_string()),
        RunError::Failed | RunError::TooLong | RunError::OutputTooBig | RunError::BadPicture => {
            refusal(io::ErrorKind::InvalidData, otherwise)
        }
    }
}
