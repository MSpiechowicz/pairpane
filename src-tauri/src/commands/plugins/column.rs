//! `columns_plugin`: the values that a plugin's column shows for the files in view. The plugin is asked for one file at a time
//! (`pairpane_plugins` runs it in its sandbox); what stands around that is here.
//!
//! - What the page sent is checked before a thread is taken: the folder passes `resolve`, a call has at most [`MAX_NAMES`]
//!   names, and the plugin is one that is turned on with the hash that was turned on (`the plugin is not enabled`, `the
//!   plugin has changed; enable it again`, both `invalidInput`), and again between two files of a call: a plugin that is
//!   turned off (or whose file was found changed) while a call runs is not asked for the next file, and the call is answered
//!   as far as it got. A name that is not one plain name that fits has `None` in
//!   its place, as it would for any file that cannot be read.
//! - The folder is followed as the page sent it, and the file itself never is. The plugin gets the name, the full size of
//!   the file and the first bytes that it declared it reads (`pairpane_core::view::columns::head`), never the folder. A file
//!   that is not a regular file on this computer (a link, a folder, a cloud placeholder, a missing one) or cannot be read has
//!   `None`; so has a file the plugin has no value for.
//! - A plugin that fails for a file (too slow, too much memory, a value that is too long, a trap) is answered for that file
//!   as `{ problem }` with the fixed text of the failure, and the next file is tried: one file never fails the batch.
//! - One call runs on a blocking thread that holds a place of a [`ThreadCap`] until it ends ([`RUN_THREADS`]); a call that
//!   finds both places taken is refused as `busy`, and the page asks again. A call is answered in the order of its names, but
//!   may be answered only as far as it got: it stops before the next file when it has taken [`BUDGET`]'s 2 seconds or has read
//!   its 64 MiB of heads (the first file always runs), and the page asks again for the rest.
//! - [`Plugins::shut_down`] stops the call that runs (within about 10 ms) and any that comes after: it is answered as `io`.

use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use pairpane_core::listing::platform;
use pairpane_core::model::{IpcErrorCode, PluginCell, PluginKind, PluginOutcome, PluginRef, PluginSortKey};
use pairpane_core::view::columns::head;
use pairpane_plugins::{Cell, Kind, Plugin, RunError, SortKey};
use tauri::State;

use super::Plugins;
use crate::commands::columns::checked;
use crate::commands::items::{begin, blocking};
use crate::commands::panes::resolve;
use crate::commands::view::view_error;
use crate::error::{CommandError, CommandResult};

/// The most names one call takes.
const MAX_NAMES: usize = 64;

/// Calls that run at once.
pub(super) const RUN_THREADS: usize = 2;

/// What a call may spend: the next file is left to the next call once `time` has passed or `bytes` of heads have been read.
#[derive(Clone, Copy)]
pub(super) struct Budget {
    pub(super) time: Duration,
    pub(super) bytes: u64,
}

/// The budget of a call: 2 seconds and 64 MiB.
pub(super) const BUDGET: Budget = Budget {
    time: Duration::from_secs(2),
    bytes: 64 * 1024 * 1024,
};

impl Plugins {
    /// The values of `plugin` for the files `names` of the folder `path`, in the order of the names (an answered prefix; see
    /// the module).
    pub(super) async fn value(
        &self,
        path: String,
        names: Vec<String>,
        plugin: PluginRef,
    ) -> CommandResult<Vec<Option<PluginOutcome>>> {
        if names.len() > MAX_NAMES {
            return Err(CommandError::new(
                IpcErrorCode::InvalidInput,
                format!("ask for at most {MAX_NAMES} names at a time"),
            ));
        }

        let folder = resolve(Some(path), None)?;
        let running = self.shared.running(&plugin, PluginKind::Column)?;
        // A name that fails the check is read as no file: `None` in its place, and nothing is opened for it.
        let names: Vec<Option<String>> = names
            .into_iter()
            .map(|name| checked(&folder, &name).is_ok().then_some(name))
            .collect();
        let permit = begin(&self.shared.runs, RUN_THREADS)?;
        let cancel = Arc::clone(&self.shared.cancel);
        let shared = Arc::clone(&self.shared);

        let answered = blocking(permit, move || {
            let folder = platform::local_path(&folder)?;

            run(&running, &folder, &names, &cancel, BUDGET, || shared.is_on(&plugin))
        })
        .await?;

        answered.map_err(|error| view_error(&error))
    }
}

/// `names` asked of `plugin` in `folder`, as far as `budget` goes, or as far as `still_on` says that the plugin is turned on
/// (asked before every file but the first). A stop (`cancel`) is `Interrupted`.
pub(super) fn run(
    plugin: &Plugin,
    folder: &Path,
    names: &[Option<String>],
    cancel: &Arc<AtomicBool>,
    budget: Budget,
    still_on: impl Fn() -> bool,
) -> io::Result<Vec<Option<PluginOutcome>>> {
    let started = Instant::now();
    // A viewer is never asked here (`running` refuses it), so it has nothing to read.
    let head_bytes = match plugin.info().kind {
        Kind::Column { head_bytes, .. } => head_bytes,
        Kind::Viewer { .. } | Kind::Archive { .. } => 0,
    };
    let declared = usize::try_from(head_bytes).unwrap_or(usize::MAX);
    let mut read = 0_u64;
    let mut outcomes = Vec::with_capacity(names.len());

    for name in names {
        // The first file always runs, so a call always makes some progress.
        if !outcomes.is_empty() && (started.elapsed() >= budget.time || read >= budget.bytes || !still_on()) {
            break;
        }

        if cancel.load(Ordering::Relaxed) {
            return Err(io::Error::from(io::ErrorKind::Interrupted));
        }

        let Some(name) = name else {
            outcomes.push(None);
            continue;
        };
        // A file that cannot be read has no value, and it is not the plugin's problem.
        let Ok((size, bytes)) = head(folder, name, declared) else {
            outcomes.push(None);
            continue;
        };
        read += bytes.len() as u64;

        outcomes.push(match plugin.value(name, size, &bytes, cancel) {
            Ok(cell) => cell.map(outcome),
            Err(RunError::Cancelled) => return Err(io::Error::from(io::ErrorKind::Interrupted)),
            Err(error) => Some(PluginOutcome::Problem {
                problem: error.to_string(),
            }),
        });
    }

    Ok(outcomes)
}

/// The value the page is told of a cell.
fn outcome(cell: Cell) -> PluginOutcome {
    PluginOutcome::Value(PluginCell {
        text: cell.text,
        sort: cell.sort.map(|key| match key {
            SortKey::Number(number) => PluginSortKey::Number(number),
            SortKey::Text(text) => PluginSortKey::Text(text),
        }),
    })
}

/// The values of the column of the plugin `plugin` (an id and the hash that was turned on) for the files `names` of the folder
/// `path`, from the start of the list: one entry for each name that was answered, in order, `null` for a name that is not a
/// plain name, is not a regular file on this computer (a link is not followed), cannot be read, or that the plugin has no
/// value for, and `{ problem }` (a fixed text) for a file the plugin failed on. A call that took 2 seconds or read 64 MiB
/// answers only the names it got to (never none), and the page asks for the rest. At most 64 names (`invalidInput`
/// beyond that); `invalidInput` too when the plugin is not turned on or its file has changed since it was; `busy` when two
/// calls are already running, `io` when the app is exiting.
#[tauri::command]
pub async fn columns_plugin(
    plugins: State<'_, Plugins>,
    path: String,
    names: Vec<String>,
    plugin: PluginRef,
) -> CommandResult<Vec<Option<PluginOutcome>>> {
    plugins.value(path, names, plugin).await
}
