//! Putting a plugin in the plugins folder: `plugins_add` copies in a file that the user picks, and `plugins_open_folder` hands
//! the folder to the system's file manager.
//!
//! The page never names a file: `plugins_add` opens the system's file picker here (behind [`Picker`], so tests answer it
//! without a screen), so what is copied is a file the user chose in a dialog of the shell. The file is checked before
//! anything is written: it must be a regular file of at most 16 MiB, and it must load as a plugin (compiled, and asked to
//! describe itself, in the sandbox). It is then written as `<id>.wasm`, the id being the one the plugin gives itself, to a
//! temporary file that is made new (a leftover one is removed first, a link as a link and never through it), flushed and
//! renamed, so the folder never holds half a plugin. A file is opened before it is looked at, and never waited on (a pipe
//! swapped in for it is refused), and what is checked is the open file, not the path again. A plugin that is installed already
//! under that id with the same hash is left as it is; with another hash it is refused ("a plugin with this id is installed
//! already; remove the installed one first"), and the installed file is never overwritten. An added plugin is off until the
//! user turns it on. The texts of the refusals are fixed and hold no path.
//!
//! The picker waits for the user, so `plugins_add` runs on a blocking thread, one at a time ([`INSTALL_THREADS`]).

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use pairpane_core::model::{IpcErrorCode, PluginInfo};
use pairpane_core::plugins::{MAX_PLUGIN_BYTES, MAX_PLUGINS, TOO_BIG, hash_of};
use pairpane_plugins::Limits;
use tauri::{AppHandle, State};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

use super::{NO_FOLDER, Plugins, Shared, described, lock};
use crate::commands::items::{begin, blocking};
use crate::error::{CommandError, CommandResult};

/// Installs at once (the picker is on the screen for as long as the user takes).
pub(super) const INSTALL_THREADS: usize = 1;

/// Openings of the folder at once.
const OPEN_THREADS: usize = 1;

/// The text of the refusal of a file that is not a regular file.
const NOT_A_FILE: &str = "a plugin is a regular file only";

/// The text of the refusal of a file that cannot be read.
const UNREADABLE: &str = "the plugin file cannot be read";

/// The text of the refusal of an id that is installed with another file.
const CLASH: &str = "a plugin with this id is installed already; remove the installed one first";

/// What the user is asked, in a dialog of the shell. It blocks until the answer, so it is called on a blocking thread.
pub(super) trait Picker: Send + Sync {
    /// The file the user picked; `None` when the picker was cancelled or the pick is not a file of this computer.
    fn pick_plugin(&self) -> Option<PathBuf>;
}

/// The picker of the app.
struct Native(AppHandle);

impl Picker for Native {
    fn pick_plugin(&self) -> Option<PathBuf> {
        // One picker on the screen at a time: one that comes while another is open waits for it.
        static ON_SCREEN: Mutex<()> = Mutex::new(());
        let _on_screen = ON_SCREEN.lock().unwrap_or_else(PoisonError::into_inner);

        self.0
            .dialog()
            .file()
            .set_title("Choose a plugin")
            .add_filter("Pairpane plugin", &["wasm"])
            .blocking_pick_file()
            .and_then(|picked| picked.into_path().ok())
    }
}

impl Plugins {
    /// `plugins_add` with the file picked by `picker`.
    pub(super) async fn add(&self, picker: Arc<dyn Picker>) -> CommandResult<Option<PluginInfo>> {
        let permit = begin(&self.shared.installs, INSTALL_THREADS)?;
        let shared = Arc::clone(&self.shared);

        blocking(permit, move || shared.install(picker.as_ref())).await?
    }

    /// Makes the plugins folder when it is missing and has `open` open it (with the path as text).
    pub(super) async fn open_folder(
        &self,
        open: impl FnOnce(String) -> Result<(), String> + Send + 'static,
    ) -> CommandResult<()> {
        let Some(folder) = self.shared.folder.clone() else {
            return Err(no_folder());
        };
        let permit = begin(&self.shared.opens, OPEN_THREADS)?;

        blocking(permit, move || {
            fs::create_dir_all(&folder).map_err(|error| {
                tracing::warn!(%error, "cannot create the plugins folder");

                CommandError::new(IpcErrorCode::Io, "the plugins folder cannot be created")
            })?;

            let not_opened = || CommandError::new(IpcErrorCode::Process, "the plugins folder could not be opened");
            // What was checked is what is handed over: the folder the path leads to, not the path again.
            let real = fs::canonicalize(&folder).ok().filter(|real| real.is_dir());
            let Some(text) = real.as_deref().and_then(Path::to_str) else {
                return Err(not_opened());
            };

            open(text.to_owned()).map_err(|detail| {
                tracing::warn!(detail, "cannot open the plugins folder");

                not_opened()
            })
        })
        .await?
    }
}

impl Shared {
    /// What `plugins_add` does once it is on its thread.
    fn install(&self, picker: &dyn Picker) -> CommandResult<Option<PluginInfo>> {
        let Some(folder) = self.folder.as_deref() else {
            return Err(no_folder());
        };
        let Some(picked) = picker.pick_plugin() else {
            return Ok(None);
        };

        let bytes = read_picked(&picked)?;
        let host = self
            .host()
            .map_err(|error| CommandError::new(IpcErrorCode::Unsupported, error.to_string()))?;
        let plugin = host
            .load_until(&bytes, &Limits::default(), &self.cancel)
            .map_err(|error| CommandError::new(IpcErrorCode::InvalidInput, error.to_string()))?;

        let hash = hash_of(&bytes);
        let file = format!("{}.wasm", plugin.info().id);
        copy_in(folder, &file, &bytes, &hash)?;

        // Listed with the next listing without being compiled again (unless the cache is as full as a folder can be). It is
        // off, so only what it said about itself is kept.
        let mut known = lock(&self.known);
        if known.len() < MAX_PLUGINS {
            known.insert(hash.clone(), Ok(plugin.info().clone()));
        }

        Ok(Some(described(&file, &hash, plugin.info())))
    }
}

/// The picked file, read whole: a regular file (a link is followed, it is the user's pick) of at most 16 MiB.
fn read_picked(picked: &Path) -> CommandResult<Vec<u8>> {
    let unreadable = |error: io::Error| {
        tracing::debug!(%error, "cannot read the picked plugin");

        CommandError::new(IpcErrorCode::Io, UNREADABLE)
    };
    // The open file is the one that is looked at: a pipe swapped in for the path after a look at the path would otherwise
    // be waited on.
    let file = match open_regular(picked, true) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::InvalidInput => {
            return Err(CommandError::new(IpcErrorCode::InvalidInput, NOT_A_FILE));
        }
        Err(error) => return Err(unreadable(error)),
    };

    if file.metadata().map_err(unreadable)?.len() > MAX_PLUGIN_BYTES {
        return Err(too_big());
    }

    // A file that grows while it is read is held to the cap as well.
    let mut bytes = Vec::new();
    file.take(MAX_PLUGIN_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(unreadable)?;

    if bytes.len() as u64 > MAX_PLUGIN_BYTES {
        return Err(too_big());
    }

    Ok(bytes)
}

/// Opens `path` for reading without ever waiting (on a pipe, say) and refuses what is not a regular file as `InvalidInput`,
/// by what the open file says. `follow` tells whether a link as the last part of the path is followed.
pub(super) fn open_regular(path: &Path, follow: bool) -> io::Result<File> {
    let file = open_for_reading(path, follow)?;

    if !file.metadata()?.is_file() {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }

    Ok(file)
}

#[cfg(unix)]
fn open_for_reading(path: &Path, follow: bool) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;

    use rustix::fs::OFlags;

    let mut flags = OFlags::NONBLOCK | OFlags::NOCTTY;
    if !follow {
        flags |= OFlags::NOFOLLOW;
    }

    OpenOptions::new()
        .read(true)
        .custom_flags(flags.bits() as i32)
        .open(path)
}

/// Windows refuses to open a folder (access denied) instead of opening it: what is there that is not a file is said so,
/// as on Unix, where the open handle tells.
#[cfg(not(unix))]
fn open_for_reading(path: &Path, _follow: bool) -> io::Result<File> {
    File::open(path).map_err(|error| match fs::symlink_metadata(path) {
        Ok(found) if !found.is_file() => io::Error::from(io::ErrorKind::InvalidInput),
        _ => error,
    })
}

/// Writes `bytes` as the file `file` of `folder`, which is made if it is missing, unless that file is there already: the
/// same bytes are left as they are, anything else is refused.
fn copy_in(folder: &Path, file: &str, bytes: &[u8], hash: &str) -> CommandResult<()> {
    let failed = |error: io::Error| {
        tracing::warn!(%error, "cannot write the plugin");

        CommandError::new(IpcErrorCode::Io, "the plugin cannot be added")
    };
    fs::create_dir_all(folder).map_err(failed)?;
    let target = folder.join(file);

    match fs::symlink_metadata(&target) {
        // Only a regular file there can be this plugin: a link (not followed on any system) is a clash.
        Ok(found) if found.is_file() && installed_hash(&target).is_some_and(|installed| installed == hash) => {
            return Ok(());
        }
        Ok(_) => return Err(CommandError::new(IpcErrorCode::InvalidInput, CLASH)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(failed(error)),
    }

    // Written and flushed completely before it takes its place; the name does not end in `.wasm`, so it is never listed.
    let temporary = target.with_added_extension("tmp");
    // A hard link takes the name only if nothing has it (a plugin put there meanwhile is never replaced); a file system
    // without hard links gets the rename.
    let written = write_synced(&temporary, bytes).and_then(|()| match fs::hard_link(&temporary, &target) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Err(error),
        Err(_) => fs::rename(&temporary, &target),
    });
    fs::remove_file(&temporary).ok();

    written.map_err(|error| {
        if error.kind() == io::ErrorKind::AlreadyExists {
            return CommandError::new(IpcErrorCode::InvalidInput, CLASH);
        }

        failed(error)
    })
}

/// Writes `bytes` to a file that is new at `path`. A leftover of an earlier try is removed first when it is a regular file
/// or a link (the link itself: what it points to is never touched), and the new file is made so that it cannot be a link
/// that was put there in between (`create_new` fails on anything that is there).
fn write_synced(path: &Path, bytes: &[u8]) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(left) if left.is_file() || left.file_type().is_symlink() => fs::remove_file(path)?,
        Ok(_) | Err(_) => {}
    }

    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(bytes)?;

    file.sync_all()
}

/// The hash of the plugin installed as `target`; `None` when it is not a regular file (a link is not one), is too big or
/// cannot be read.
fn installed_hash(target: &Path) -> Option<String> {
    let mut bytes = Vec::new();
    open_regular(target, false)
        .ok()?
        .take(MAX_PLUGIN_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;

    (bytes.len() as u64 <= MAX_PLUGIN_BYTES).then(|| hash_of(&bytes))
}

fn too_big() -> CommandError {
    CommandError::new(IpcErrorCode::InvalidInput, TOO_BIG)
}

fn no_folder() -> CommandError {
    CommandError::new(IpcErrorCode::Unsupported, NO_FOLDER)
}

/// Lets the user pick a plugin file (`.wasm`) and copies it into the plugins folder as `<id>.wasm`, the id being the one the
/// plugin gives itself, once it has loaded as a plugin; answers with what the list says of it: `None` when the picker was
/// cancelled. The plugin is off until the user turns it on. `invalidInput` ("the plugin file is too big", "a plugin is a regular
/// file only", the fixed text of a file that is not a plugin) for a file that is refused, and `invalidInput` ("a plugin with
/// this id is installed already; remove the installed one first") for an id that is installed with another file; `busy` when
/// another is being added, `unsupported` where plugins cannot run or there is no folder.
#[tauri::command]
pub async fn plugins_add(app: AppHandle, plugins: State<'_, Plugins>) -> CommandResult<Option<PluginInfo>> {
    plugins.add(Arc::new(Native(app))).await
}

/// Opens the plugins folder with the system's file manager, making it first when it is missing.
#[tauri::command]
pub async fn plugins_open_folder(app: AppHandle, plugins: State<'_, Plugins>) -> CommandResult<()> {
    plugins
        .open_folder(move |folder| {
            app.opener()
                .open_path(folder, None::<&str>)
                .map_err(|error| error.to_string())
        })
        .await
}
