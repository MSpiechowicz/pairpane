//! Enter on a file: `file_open` opens it with the program the user chose for its type in `settings.json` (the `open`
//! rules), and with nothing else.
//!
//! A program or a script is never run from here: Enter on one is answered `runnable`, and the page offers to view or edit
//! it. A program of a rule is started like the external editor (see [`launch`]) and needs the user's allowance in the
//! same way, once per program and arguments in a run. A file no rule is for is answered `noProgram`: it is not handed
//! to the system's opener, which may go by what the file holds and run it (a Windows program named `notes.json`, under
//! Wine). Only a folder of this machine is handled: the page does not ask for a file of a remote folder, a device or an
//! archive.

use pairpane_core::edit;
use pairpane_core::model::{FileOpen, IpcErrorCode};
use pairpane_core::ops;
use pairpane_core::settings::{self, Settings};
use tauri::{AppHandle, State};

use super::launch::OPENER;
use super::{Editor, LAUNCH_THREADS, ask_user, checked, external_error};
use crate::commands::items::in_folder;
use crate::error::{CommandError, CommandResult};

impl Editor {
    /// Opens the file `name` of the folder `path`: nothing for a program or a script (`Runnable`); else the program of
    /// the first `open` rule of the settings that has the file's type, which the user must have allowed in this run
    /// (`ask`, given the question, on the blocking thread, so it may wait for the answer); else nothing (`NoProgram`).
    /// Settings that are not valid are an error.
    pub(super) async fn open_file(
        &self,
        path: String,
        name: String,
        ask: impl FnOnce(String) -> bool + Send + 'static,
    ) -> CommandResult<FileOpen> {
        let folder = checked(path, &name)?;
        if ops::is_runnable(&name) {
            return Ok(FileOpen::Runnable);
        }

        let settings = self.settings.clone();
        let permit = self
            .launches
            .acquire(LAUNCH_THREADS)
            .ok_or_else(|| CommandError::new(IpcErrorCode::Busy, "a program is being started; try again shortly"))?;
        let launcher = self.launcher();

        in_folder(permit, folder, move |actual| {
            let (loaded, revision) = match &settings {
                Some(file) => settings::load_with_revision(file)?,
                None => (Settings::default(), 0),
            };
            let file = actual.join(&name);
            edit::check_regular(&file)?;

            match loaded.open_rule(&name) {
                Some(rule) => launcher
                    .start(&rule.program, &rule.args, revision, &file, &OPENER, ask)
                    .map(|()| FileOpen::Opened),
                None => Ok(FileOpen::NoProgram),
            }
        })
        .await?
        .map_err(|error| external_error(&error))
    }
}

/// Opens the file `name` of the folder `path` (a folder of this machine) when Enter is pressed on it, with the program
/// the settings name for its type; `runnable` for a program or a script, which is not run, and `noProgram` when no rule
/// is for it. A program of the settings is asked about in a native dialog the first time it starts in a run.
#[tauri::command]
pub async fn file_open(
    app: AppHandle,
    editor: State<'_, Editor>,
    path: String,
    name: String,
) -> CommandResult<FileOpen> {
    editor
        .open_file(path, name, move |question| ask_user(&app, question))
        .await
}

#[cfg(test)]
pub(super) mod tests;
