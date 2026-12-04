//! Plugins, of three kinds (a column of the detailed view, a view of a whole file, or a reader of an archive format):
//! `plugins_list` (what the plugins folder holds), `plugins_enable` (which of them the user has turned on), `plugins_add` and
//! `plugins_open_folder` (putting a plugin in the folder) in this file and `install.rs`, and `columns_plugin` (the values of a
//! plugin's column for the files in view) in `column.rs`. What a viewer plugin makes of a file is asked for by `view_plugin`
//! (`view/plugin.rs`), and the choice of the plugin for it is made in `viewer.rs`. An archive plugin is chosen by the name of
//! the archive and read through the reader of `archive.rs`, which the archive commands (`archives.rs`) hand to the archive
//! code. What a plugin is, and why it runs in the app's own process, is in `pairpane_plugins` and `docs/plugins.md`; the
//! plugin files are read by `pairpane_core::plugins`; this module is what stands around those.
//!
//! - Nothing happens until it is asked for. [`Plugins::new`] only remembers where the folder is: the folder is not read, no
//!   plugin is compiled and the engine ([`Host`]) is not made, so an app with no plugin turned on never pays for any of it
//!   (and, because the engine's clock thread starts with its first call, never has that thread either).
//! - A listing reads the folder one file at a time (so no more than one file's bytes are held at once, not all 32),
//!   compiles every file whose hash it has not seen and asks it to describe itself (in the sandbox, as a call that is
//!   limited like any other), so Settings can say what a plugin is before it is turned on. Only what the plugin said about
//!   itself (its [`Info`]) is kept, keyed by the hash of the file, or the reason it is refused when that reason is a fact
//!   of the file (not a plugin, imports, a bad description, too big); the compiled code is dropped at once, so a plugin
//!   that is not turned on holds no memory, and the next listing neither compiles nor describes an unchanged file again. A
//!   failure that may pass (too slow, out of memory, a trap in `describe`) is shown for that listing and tried again by the
//!   next one. It runs on a blocking thread that holds the one place of its [`ThreadCap`] ([`SCAN_THREADS`]); a listing
//!   that finds the place taken is refused as `busy`.
//! - A file that is too big, cannot be read, is not a plugin or describes itself unusably is listed with the fixed text of
//!   the problem and no id, and so is each of two files that have the same id ("two plugins have the id X; remove one"): a
//!   plugin with a problem is never turned on. The list holds file names and what a plugin says about itself (checked and
//!   cleaned by `pairpane_plugins`), never a path. Where the engine cannot start, the files are listed as such, `available`
//!   is `false` and none can be turned on.
//! - What is turned on is a list of an id and a hash ([`PluginRef`]), the page's to keep in `state.json`; `plugins_enable`
//!   hands it to this run, and only the ones that the last listing found whole, with the very hash it found, are kept (and
//!   answered): a file that changed has another hash and is off until the user turns it on again. A listing drops what it
//!   no longer finds from the turned-on ones too. Turning a plugin on compiles it (on a blocking thread, see `enable.rs`),
//!   from the bytes of the file that are hashed when they are read, so what runs is exactly the file with that hash; the
//!   compiled plugins are kept for the turned-on ones only.
//! - One lock, [`Shared::choice`], holds what was listed, what is turned on and what is compiled for it, so a listing and
//!   a turning-on can never undo each other; [`Shared::known`] is a second lock that is never held with it.
//! - All kinds are listed, turned on and kept the same way, under one id space (two files with one id are both refused,
//!   whatever their kinds). What asks for a plugin says which kind it needs (`enable.rs`): a column call gets no viewer,
//!   a view gets no column and an archive reader is neither.
//!   Opening a file or an archive never builds the engine: `viewer_for` and `archive_for` look only at what is already
//!   compiled for the turned-on plugins, so with nothing turned on, a viewer session or an archive costs nothing here.
//! - [`Plugins::shut_down`] stops every running plugin call (the engine's clock notices it within about 10 ms: a column, a
//!   view and an archive session's `entries` or `read` alike), as the app exits, and no call starts after. The `describe`
//!   call of a plugin that is being loaded watches the flag too; the compiling itself cannot be stopped (Wasmtime has no
//!   way to) and ends by itself.
//!
//! No text sent to the page holds a path; details go to the log.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering, fence};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use pairpane_core::model::{IpcErrorCode, PluginInfo, PluginKind, PluginList, PluginRef, PluginSortKind};
use pairpane_core::plugins::{MAX_PLUGINS, PluginFile, UNREADABLE, scan};
use pairpane_plugins::{Host, Info, Kind, Limits, LoadError, Plugin, SortKind, Unavailable};
use tauri::State;

use super::items::{begin, blocking};
use super::limit::ThreadCap;
use crate::error::{CommandError, CommandResult};

pub(super) mod archive;
#[cfg(test)]
pub(in crate::commands) mod archive_tests;
pub mod column;
#[cfg(test)]
mod column_tests;
mod enable;
#[cfg(test)]
mod enable_tests;
pub mod install;
#[cfg(test)]
mod install_tests;
#[cfg(test)]
mod listing_tests;
#[cfg(test)]
pub(in crate::commands) mod tests;
pub(super) mod viewer;
#[cfg(test)]
pub(in crate::commands) mod viewer_tests;

/// Listings of the folder at once: each may compile up to 32 files of 16 MiB.
const SCAN_THREADS: usize = 1;

/// The text of the refusal where there is no folder to keep plugins in.
const NO_FOLDER: &str = "there is no place to keep plugins on this system";

/// What the list says when it holds fewer files than the folder does.
const CUT_SHORT: &str = "Only the first 32 plugin files are listed.";

/// What a hash came to when it was described: what the plugin says about itself, or why it is none.
type Known = Result<Info, LoadError>;

/// How many places for turning plugins on: one works and the rest wait their turn (`Shared::enabling`), so two ticks in a row
/// are both answered; more than this at once is refused as busy.
const ENABLE_THREADS: usize = 4;

/// A plugin that the last listing found whole, and the file it is in.
struct Listed {
    plugin: PluginRef,
    file: String,
}

/// What was listed, what is turned on and the compiled plugins of those, under one lock (see the module).
#[derive(Default)]
struct Choice {
    /// The plugins the last listing found whole: the ones that may be turned on.
    listed: Vec<Listed>,
    /// The plugins that are turned on in this run; each is in `listed`.
    enabled: Vec<PluginRef>,
    /// The compiled plugin of each turned-on one, by hash. No other plugin is kept compiled.
    compiled: HashMap<String, Arc<Plugin>>,
}

impl Choice {
    /// Whether `plugin` is listed.
    fn lists(&self, plugin: &PluginRef) -> bool {
        self.listed.iter().any(|listed| listed.plugin == *plugin)
    }
}

/// The state of the plugin commands: where the folder is, what has been compiled and what is turned on. Cheap to clone;
/// clones are the same state (the threads that work hold one).
#[derive(Clone)]
pub struct Plugins {
    shared: Arc<Shared>,
}

/// What [`Plugins`] shares with its threads.
struct Shared {
    /// `None` when the system has no config folder; nothing is then listed or installed.
    folder: Option<PathBuf>,
    /// The engine, made by the first thing that needs it, and for good (it may be that it cannot be made).
    host: OnceLock<Result<Host, Unavailable>>,
    /// What each hash of the last listing (and of the plugins added since) came to; at most [`MAX_PLUGINS`] of them. Never
    /// held together with `choice`.
    known: Mutex<HashMap<String, Known>>,
    choice: Mutex<Choice>,
    /// Held by the thread that turns plugins on, so that two requests are answered one after the other, in turn.
    enabling: Mutex<()>,
    scans: ThreadCap,
    installs: ThreadCap,
    enables: ThreadCap,
    opens: ThreadCap,
    runs: ThreadCap,
    /// The view calls (see `viewer.rs`): one at a time, as each holds a whole file and a picture of up to 64 MiB.
    views: ThreadCap,
    /// The archive sessions (see `archive.rs`): one at a time, as each holds a whole archive of up to 64 MiB.
    archive_reads: ThreadCap,
    cancel: Arc<AtomicBool>,
}

impl Plugins {
    /// The state for the plugins folder `folder`. Reads nothing and starts nothing.
    pub fn new(folder: Option<PathBuf>) -> Self {
        Self {
            shared: Arc::new(Shared {
                folder,
                host: OnceLock::new(),
                known: Mutex::default(),
                choice: Mutex::default(),
                enabling: Mutex::default(),
                scans: ThreadCap::default(),
                installs: ThreadCap::default(),
                enables: ThreadCap::default(),
                opens: ThreadCap::default(),
                runs: ThreadCap::default(),
                views: ThreadCap::default(),
                archive_reads: ThreadCap::default(),
                cancel: Arc::default(),
            }),
        }
    }

    /// Stops the plugin calls that run and refuses any that comes after: the app is exiting. The engine's own stop ends the
    /// calls that run (whatever started them, an archive session's reads too); the flag is what the commands ask before they
    /// start one. With no engine there is no call to stop.
    pub fn shut_down(&self) {
        // SeqCst with the load in `host()`: of a shut-down and an engine made at the same time, at least one sees the
        // other, so the engine is stopped either here or there.
        self.shared.cancel.store(true, Ordering::SeqCst);
        fence(Ordering::SeqCst);

        if let Some(Ok(host)) = self.shared.host.get() {
            host.stop();
        }
    }

    /// Whether the engine was made: what the tests of "nothing is built until a plugin is needed" ask.
    #[cfg(test)]
    pub(crate) fn host_built(&self) -> bool {
        self.shared.host.get().is_some()
    }

    /// What the plugins folder holds now (see the module).
    async fn list(&self) -> CommandResult<PluginList> {
        let permit = begin(&self.shared.scans, SCAN_THREADS)?;
        let shared = Arc::clone(&self.shared);

        blocking(permit, move || shared.listing()).await?
    }

    /// Turns on the plugins of `wanted` that the last listing found whole (and no others), and answers with them. Compiling
    /// them is done on a blocking thread.
    async fn enable(&self, wanted: Vec<PluginRef>) -> CommandResult<Vec<PluginRef>> {
        let permit = begin(&self.shared.enables, ENABLE_THREADS)?;
        let shared = Arc::clone(&self.shared);

        blocking(permit, move || shared.enable(wanted)).await
    }
}

impl Shared {
    /// The engine, made now if it was not yet. One made while the app exits (or just before, when [`Plugins::shut_down`]
    /// found none to stop) is stopped at once, so no call it runs outlives the exit.
    fn host(&self) -> Result<&Host, Unavailable> {
        let host = self.host.get_or_init(Host::new).as_ref().map_err(|error| *error)?;

        fence(Ordering::SeqCst);
        if self.cancel.load(Ordering::SeqCst) {
            host.stop();
        }

        Ok(host)
    }

    /// Reads the folder, loads what is new and makes the list; remembers what it found (see the module).
    fn listing(&self) -> CommandResult<PluginList> {
        let Some(folder) = self.folder.as_deref() else {
            return Ok(PluginList {
                available: false,
                plugins: Vec::new(),
                note: Some(NO_FOLDER.to_owned()),
            });
        };

        let host = self.host();
        let mut plugins: Vec<PluginInfo> = Vec::new();
        scan(folder, |file| plugins.push(self.describe(host, file))).map_err(|error| {
            tracing::debug!(%error, "cannot read the plugins folder");

            CommandError::new(IpcErrorCode::Io, "the plugins folder cannot be read")
        })?;
        let note = (plugins.len() == MAX_PLUGINS && wasm_files(folder) > MAX_PLUGINS).then(|| CUT_SHORT.to_owned());

        mark_duplicates(&mut plugins);
        self.remember(&plugins);

        Ok(PluginList {
            available: host.is_ok(),
            plugins,
            note,
        })
    }

    /// What the list says of one file. Its bytes are gone when this returns.
    fn describe(&self, host: Result<&Host, Unavailable>, file: PluginFile) -> PluginInfo {
        let Some(bytes) = file.bytes.as_deref() else {
            return refused(&file.file, &file.hash, file.problem.unwrap_or(UNREADABLE));
        };

        let known = host
            .map_err(|error| error.to_string())
            .and_then(|host| self.know(host, &file.hash, bytes).map_err(|error| error.to_string()));

        match known {
            Ok(info) => described(&file.file, &file.hash, &info),
            Err(problem) => refused(&file.file, &file.hash, &problem),
        }
    }

    /// What the file `bytes` whose hash is `hash` says about itself: compiled and asked to describe itself unless that came
    /// to something already. The compiled plugin is dropped here (turning it on compiles it again). The lock is not held
    /// while the file is compiled. A refusal is kept only when it is a fact of the file; one that may pass is not.
    fn know(&self, host: &Host, hash: &str, bytes: &[u8]) -> Known {
        if let Some(known) = lock(&self.known).get(hash) {
            return known.clone();
        }

        let made = host
            .load_until(bytes, &Limits::default(), &self.cancel)
            .map(|plugin| plugin.info().clone());

        if made.as_ref().err().is_none_or(is_fact_of_the_file) {
            lock(&self.known).insert(hash.to_owned(), made.clone());
        }

        made
    }

    /// Keeps what the listing `plugins` found: the plugins that may be turned on, and only what is still in the folder of
    /// what was described and of what is turned on (and compiled).
    fn remember(&self, plugins: &[PluginInfo]) {
        let whole: Vec<Listed> = plugins
            .iter()
            .filter(|plugin| plugin.problem.is_none())
            .map(|plugin| Listed {
                plugin: PluginRef {
                    id: plugin.id.clone(),
                    hash: plugin.hash.clone(),
                },
                file: plugin.file.clone(),
            })
            .collect();
        let hashes: HashSet<&str> = plugins.iter().map(|plugin| plugin.hash.as_str()).collect();

        lock(&self.known).retain(|hash, _| hashes.contains(hash.as_str()));

        let mut choice = lock(&self.choice);
        choice.listed = whole;
        let kept: Vec<PluginRef> = choice
            .enabled
            .iter()
            .filter(|plugin| choice.lists(plugin))
            .cloned()
            .collect();
        choice
            .compiled
            .retain(|hash, _| kept.iter().any(|plugin| plugin.hash == *hash));
        choice.enabled = kept;
    }
}

/// Whether a refusal is a fact of the file (the same file is refused the same way every time), so it may be remembered. A
/// timeout, a lack of memory or a trap of `describe` may pass, and is tried again at the next listing.
fn is_fact_of_the_file(error: &LoadError) -> bool {
    match error {
        LoadError::TooBig | LoadError::NotAPlugin | LoadError::HasImports | LoadError::BadDescription => true,
        LoadError::TimedOut | LoadError::OutOfMemory | LoadError::Failed => false,
    }
}

/// How many files of `folder` are named like plugins and are regular files (what `scan` would list without its cap).
fn wasm_files(folder: &Path) -> usize {
    fs::read_dir(folder).map_or(0, |entries| {
        entries
            .filter_map(Result::ok)
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
            .filter(|entry| {
                Path::new(&entry.file_name())
                    .extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("wasm"))
            })
            .count()
    })
}

/// What the list says of a file that is a plugin: what it said about itself. A viewer has no column, so its width and head
/// are 0 and its sort is none.
fn described(file: &str, hash: &str, info: &Info) -> PluginInfo {
    let (kind, width, head_bytes, sort, extensions) = match &info.kind {
        Kind::Column {
            width,
            head_bytes,
            sort,
        } => (
            PluginKind::Column,
            *width,
            *head_bytes,
            match sort {
                SortKind::None => PluginSortKind::None,
                SortKind::Number => PluginSortKind::Number,
                SortKind::Text => PluginSortKind::Text,
            },
            Vec::new(),
        ),
        Kind::Viewer { extensions } => (PluginKind::Viewer, 0, 0, PluginSortKind::None, extensions.clone()),
        Kind::Archive { extensions } => (PluginKind::Archive, 0, 0, PluginSortKind::None, extensions.clone()),
    };

    PluginInfo {
        id: info.id.clone(),
        hash: hash.to_owned(),
        file: file.to_owned(),
        name: info.name.clone(),
        version: info.version.clone(),
        kind: Some(kind),
        label: info.label.clone(),
        width,
        head_bytes,
        sort,
        extensions,
        problem: None,
    }
}

/// What the list says of a file that cannot be turned on, for the reason `problem`: it has no id and no kind.
fn refused(file: &str, hash: &str, problem: &str) -> PluginInfo {
    PluginInfo {
        id: String::new(),
        hash: hash.to_owned(),
        file: file.to_owned(),
        name: String::new(),
        version: String::new(),
        kind: None,
        label: String::new(),
        width: 0,
        head_bytes: 0,
        sort: PluginSortKind::None,
        extensions: Vec::new(),
        problem: Some(problem.to_owned()),
    }
}

/// Gives each plugin that shares its id with another the problem that says so: neither can be turned on.
fn mark_duplicates(plugins: &mut [PluginInfo]) {
    let mut seen = HashSet::new();
    let mut twice = HashSet::new();

    for plugin in plugins.iter().filter(|plugin| plugin.problem.is_none()) {
        if !seen.insert(plugin.id.clone()) {
            twice.insert(plugin.id.clone());
        }
    }

    for plugin in plugins.iter_mut().filter(|plugin| plugin.problem.is_none()) {
        if twice.contains(&plugin.id) {
            plugin.problem = Some(format!("two plugins have the id {}; remove one", plugin.id));
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The plugin files of the plugins folder, each with what it says about itself, or why it cannot be turned on: names and
/// words only, never a path. The folder is read, and every file that was not seen before is compiled and asked to describe
/// itself, in the sandbox, so this can take a moment the first time. `available` is `false` where plugins cannot run on this
/// system (the files are listed, none can be turned on), and `note` says when the list is cut short (only 32 files are
/// listed). `busy` when a listing is already being made, `io` when the folder cannot be read.
#[tauri::command]
pub async fn plugins_list(plugins: State<'_, Plugins>) -> CommandResult<PluginList> {
    plugins.list().await
}

/// Turns on, for this run, the plugins of `enabled` (replacing the ones that were turned on), and answers with the ones that
/// were: those that the last listing found whole, with the very hash it found (a plugin whose file changed, one that has a
/// problem and one that is not listed are left out). The answer is what the page shows as on. The plugins are compiled
/// here, so this can take a moment; `busy` when four requests are already waiting.
#[tauri::command]
pub async fn plugins_enable(plugins: State<'_, Plugins>, enabled: Vec<PluginRef>) -> CommandResult<Vec<PluginRef>> {
    plugins.enable(enabled).await
}
