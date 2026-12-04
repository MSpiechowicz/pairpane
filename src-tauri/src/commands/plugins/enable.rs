//! Turning plugins on and asking which one runs: what [`Plugins::enable`] does on its thread, and the check that
//! `columns_plugin` and `view_plugin` make before and during a call.
//!
//! A plugin is compiled when it is turned on, not before: the listing keeps what a plugin says about itself and drops the
//! compiled code. The file is read again then, by the name the listing found it under, through the same reading as the
//! listing ([`read_file`]: no link followed, 16 MiB at most), and the hash of the bytes that were read has to be the hash
//! that was asked for; those very bytes are compiled. So what runs is always the file that has the hash that was turned
//! on, and a file that changed in between is simply not turned on.
//!
//! Turning on happens in two steps with the lock free in between, because compiling takes a while: [`Shared::prepare`]
//! compiles what is wanted and listed, and [`Shared::commit`] takes the result under the lock of [`Shared::choice`], keeps
//! only what is listed *then*, and writes the turned-on set. A listing that came between the two (and dropped a plugin that
//! became a duplicate, changed, or has a problem) is therefore never undone by a turning-on that started before it.

use std::sync::Arc;

use pairpane_core::model::{IpcErrorCode, PluginKind, PluginRef};
use pairpane_core::plugins::{clean_refs, read_file};
use pairpane_plugins::{Kind, Limits, Plugin};

use super::{Shared, lock};
use crate::error::{CommandError, CommandResult};

/// The text of the refusal of a plugin that is not turned on.
const NOT_ENABLED: &str = "the plugin is not enabled";

/// The text of the refusal of a plugin whose file is not the one that was turned on.
const CHANGED: &str = "the plugin has changed; enable it again";

/// The text of the refusal of a viewer plugin asked for a column.
const NOT_A_COLUMN: &str = "the plugin does not add a column";

/// The text of the refusal of a column plugin asked to show a file.
const NOT_A_VIEWER: &str = "the plugin does not show files";

/// The text of the refusal of a column or viewer plugin asked to read an archive.
const NOT_AN_ARCHIVE_READER: &str = "the plugin does not read archives";

/// A plugin that is wanted, listed and compiled, ready to be turned on.
type Prepared = (PluginRef, Arc<Plugin>);

impl Shared {
    /// Turns on the plugins of `wanted` that the last listing found whole, with the very hash it found, and answers with
    /// them (see the module). What was turned on before is replaced.
    pub(super) fn enable(&self, wanted: Vec<PluginRef>) -> Vec<PluginRef> {
        // One request at a time, in turn, so the last one asked is the one that stays.
        let _turn = lock(&self.enabling);

        let prepared = self.prepare(wanted);

        self.commit(prepared)
    }

    /// The plugins of `wanted` (one for each id, the first one asked for) that are listed now and compiled: one that is
    /// compiled already is not compiled again.
    pub(super) fn prepare(&self, wanted: Vec<PluginRef>) -> Vec<Prepared> {
        let mut found = Vec::new();

        for plugin in clean_refs(wanted) {
            let (file, compiled) = {
                let choice = lock(&self.choice);
                let Some(listed) = choice.listed.iter().find(|listed| listed.plugin == plugin) else {
                    continue;
                };

                (listed.file.clone(), choice.compiled.get(&plugin.hash).cloned())
            };

            if let Some(compiled) = compiled.or_else(|| self.compile(&file, &plugin)) {
                found.push((plugin, compiled));
            }
        }

        found
    }

    /// The plugin made of the file `file` of the folder, if it is still the one with `plugin`'s hash and loads as that
    /// plugin. Nothing is run but the bytes whose hash was checked.
    fn compile(&self, file: &str, plugin: &PluginRef) -> Option<Arc<Plugin>> {
        let host = self.host().ok()?;
        let read = read_file(self.folder.as_deref()?, file).ok()?;
        let bytes = read.bytes.as_deref().filter(|_| read.hash == plugin.hash)?;

        host.load_until(bytes, &Limits::default(), &self.cancel)
            .ok()
            .map(Arc::new)
            .filter(|compiled| compiled.info().id == plugin.id)
    }

    /// Makes `prepared` what is turned on, less what the last listing no longer lists; the lock is held for the check and
    /// the write together. Answers with what is turned on.
    pub(super) fn commit(&self, prepared: Vec<Prepared>) -> Vec<PluginRef> {
        let mut choice = lock(&self.choice);
        let kept: Vec<Prepared> = prepared
            .into_iter()
            .filter(|(plugin, _)| choice.lists(plugin))
            .collect();

        choice.compiled = kept
            .iter()
            .map(|(plugin, compiled)| (plugin.hash.clone(), Arc::clone(compiled)))
            .collect();
        choice.enabled = kept.into_iter().map(|(plugin, _)| plugin).collect();

        choice.enabled.clone()
    }

    /// Whether `plugin` is turned on right now (and still listed).
    pub(super) fn is_on(&self, plugin: &PluginRef) -> bool {
        let choice = lock(&self.choice);

        choice.enabled.contains(plugin) && choice.lists(plugin)
    }

    /// The plugin that is turned on as `plugin` and compiled, and is of the kind `want`, or why it is not (fixed texts).
    pub(super) fn running(&self, plugin: &PluginRef, want: PluginKind) -> CommandResult<Arc<Plugin>> {
        self.running_text(plugin, want)
            .map_err(|text| CommandError::new(IpcErrorCode::InvalidInput, text))
    }

    /// [`Shared::running`] with the text of the refusal alone (every refusal is `invalidInput`), for what answers in
    /// `io::Error`s.
    pub(super) fn running_text(&self, plugin: &PluginRef, want: PluginKind) -> Result<Arc<Plugin>, &'static str> {
        let choice = lock(&self.choice);

        let listed_and_on = choice.enabled.contains(plugin) && choice.lists(plugin);

        if listed_and_on && let Some(found) = choice.compiled.get(&plugin.hash) {
            return match (&found.info().kind, want) {
                (Kind::Column { .. }, PluginKind::Column)
                | (Kind::Viewer { .. }, PluginKind::Viewer)
                | (Kind::Archive { .. }, PluginKind::Archive) => Ok(Arc::clone(found)),
                (Kind::Viewer { .. } | Kind::Archive { .. }, PluginKind::Column) => Err(NOT_A_COLUMN),
                (Kind::Column { .. } | Kind::Archive { .. }, PluginKind::Viewer) => Err(NOT_A_VIEWER),
                (Kind::Column { .. } | Kind::Viewer { .. }, PluginKind::Archive) => Err(NOT_AN_ARCHIVE_READER),
            };
        }

        // Another file is turned on under this id: the one the page means has changed.
        if choice.enabled.iter().any(|other| other.id == plugin.id) {
            Err(CHANGED)
        } else {
            Err(NOT_ENABLED)
        }
    }
}
