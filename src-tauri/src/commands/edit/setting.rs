//! `settings_editor` and `settings_file`: the external editor the settings file names, for the settings page to show,
//! and the file's path for the built-in editor to open it. Reading changes nothing; the page writes the file only
//! through `edit_save`, as valid UTF-8 settings (see the module above).

use pairpane_core::model::{EditorSetting, IpcErrorCode};
use pairpane_core::settings;
use pairpane_core::view::is_refusal;
use tauri::State;

use super::{EDIT_THREADS, Editor};
use crate::commands::items::{begin, blocking};
use crate::error::{CommandError, CommandResult};

impl Editor {
    /// The path of the settings file, made with the defaults when it was missing, on a blocking thread; `None` when
    /// the system has no config folder to keep settings in. The page opens the file at this path in the built-in
    /// editor (`edit_open`, `edit_save`), which refuses there anything but valid UTF-8 settings.
    pub(super) async fn settings_path(&self) -> CommandResult<Option<String>> {
        let Some(file) = self.settings.clone() else {
            return Ok(None);
        };
        let permit = begin(&self.threads, EDIT_THREADS)?;

        blocking(permit, move || -> CommandResult<Option<String>> {
            settings::ensure(&file).map_err(|error| {
                tracing::warn!(%error, "cannot create the settings file");

                CommandError::new(IpcErrorCode::Io, "the settings file cannot be created")
            })?;

            Ok(file.to_str().map(str::to_owned))
        })
        .await?
    }

    /// The external editor of the settings file, `None` when it sets none (the built-in editor) or there is no place for
    /// settings on this system. A file that is not valid is refused with its fixed text, as F4 would be.
    async fn editor_setting(&self) -> CommandResult<Option<EditorSetting>> {
        let Some(file) = self.settings.clone() else {
            return Ok(None);
        };
        let permit = begin(&self.threads, EDIT_THREADS)?;

        blocking(permit, move || {
            let loaded = settings::load(&file).map_err(|error| {
                if is_refusal(&error) {
                    CommandError::new(IpcErrorCode::InvalidInput, error.to_string())
                } else {
                    tracing::debug!(%error, "cannot read the settings file");
                    CommandError::new(IpcErrorCode::Io, "the settings file cannot be read")
                }
            })?;

            Ok(loaded.editor().map(|editor| EditorSetting {
                program: editor.program.trim().to_owned(),
                args: editor.args.clone(),
            }))
        })
        .await?
    }
}

/// The external editor the user's settings file names (`null`: the built-in editor), for the settings page to show.
#[tauri::command]
pub async fn settings_editor(editor: State<'_, Editor>) -> CommandResult<Option<EditorSetting>> {
    editor.editor_setting().await
}

/// The path of the settings file, made with the defaults when it was missing, for the page to open it in the
/// built-in editor (`null` when the system has no config folder to keep settings in).
#[tauri::command]
pub async fn settings_file(editor: State<'_, Editor>) -> CommandResult<Option<String>> {
    editor.settings_path().await
}
