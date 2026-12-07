//! "Open with": `file_open_with_list` lists the programs that can open a file, and `file_open_with` opens it with one of
//! them, and may save that choice as the rule for the file's type.
//!
//! The list has the installed applications that say they open the file's type (found from its extension only, never from
//! what it holds: see `pairpane_core::open_with`; on Linux, other systems list none), the one the system opens the type
//! with first, then the programs of the `open` rules. Each entry is given an id, and the last few lists are kept here, so
//! that an id starts what was listed (for the kind of file it was listed for, and no other).
//!
//! What may start without the native dialog is narrow: an application that is the system's alone (its desktop file, its
//! program and the file that gave it the type are root's and not writable by anyone else, the type is data that is shown or
//! played, not code; see `pairpane_core::open_with` and its `trusted`), whose absolute program is the one started. It is
//! started without being recorded as allowed (nothing it is not asked about is allowed for anything else), but for the pair
//! a rule is saved for with `always`: that pair is the system's and cannot be swapped, and Enter on the next file of the
//! type should not ask. Everything else, an application of the user's own folders, a program of a rule and what the page
//! types in ("Other"), is put to the user in the dialog first, once, and remembered while the program is not changed (see
//! [`approval`]); a bare program name is looked up on the `PATH` and the path found is what is asked about. A rule is
//! written to `settings.json` only after that, and before the program starts. Like Enter, nothing is handed to the
//! system's opener and a program or a script is never run.
//!
//! [`approval`]: super::approval

use std::collections::{HashMap, HashSet, VecDeque};
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use pairpane_core::edit;
use pairpane_core::model::{FileOpen, IpcErrorCode, OpenChoice, OpenSource, OpenWithChoice};
use pairpane_core::open_with::{App, apps_for};
use pairpane_core::ops;
use pairpane_core::settings::{self, OpenRule};
use pairpane_core::view::refusal;
use tauri::{AppHandle, State};

use super::launch::OPENER;
use super::{EDIT_THREADS, Editor, LAUNCH_THREADS, ask_user, checked, external_error};
use crate::commands::items::{begin, blocking, in_folder};
use crate::error::{CommandError, CommandResult};

/// The most programs one list holds, and so the most ids kept.
const MAX_LISTED: usize = 128;

/// How many lists are kept, so that a list that is asked for again does not take away what an open dialog shows.
const KEPT_LISTS: usize = 4;

/// The most arguments, and the longest one, of a program typed in.
const MAX_ARGS: usize = 32;
const MAX_ARG_BYTES: usize = 1024;

/// What an id of a list stands for.
#[derive(Clone)]
struct Listing {
    program: String,
    args: Vec<String>,
    source: OpenSource,
    /// Whether the shell may start it without asking (see the module's text).
    trusted: bool,
    /// The extension, in ASCII lower case, of the file the list was made for: the id starts it for that kind of file only.
    extension: Option<String>,
}

/// The programs of the last few lists by their ids.
#[derive(Default)]
pub(super) struct Listed(Mutex<VecDeque<HashMap<String, Listing>>>);

impl Listed {
    fn push(&self, listings: HashMap<String, Listing>) {
        let mut lists = self.0.lock().unwrap_or_else(PoisonError::into_inner);

        lists.push_front(listings);
        lists.truncate(KEPT_LISTS);
    }

    fn get(&self, id: &str) -> Option<Listing> {
        let lists = self.0.lock().unwrap_or_else(PoisonError::into_inner);

        lists.iter().find_map(|list| list.get(id)).cloned()
    }
}

/// The program `file_open_with` is to start, and whether the shell may start it without asking.
struct Chosen {
    program: String,
    args: Vec<String>,
    trusted: bool,
}

/// A choice of a list, and whether it may start without asking.
type Entry = (OpenChoice, bool);

impl Editor {
    /// The programs that open the file `name` (of the folder `path`; only the name is used): see the module's text. The
    /// ids are kept with those of the last few lists.
    pub(super) async fn open_with_list(&self, path: String, name: String) -> CommandResult<Vec<OpenChoice>> {
        checked(path, &name)?;
        // A program or a script is never opened from here, so nothing is offered for it.
        if ops::is_runnable(&name) {
            return Ok(Vec::new());
        }

        let permit = begin(&self.threads, EDIT_THREADS)?;
        let settings = self.settings.clone();
        let desktop = self.desktop.clone();
        let trust = Arc::clone(&self.trust);
        let listed = Arc::clone(&self.listed);

        blocking(permit, move || {
            // Rules that cannot be read are left out: the list is still of use, and a save of a rule says what is wrong.
            let loaded = settings.as_deref().and_then(|file| settings::load(file).ok());
            let rules = loaded.as_ref().map_or(&[][..], |loaded| loaded.open_rules());

            let extension = settings::extension(&name);
            let apps = if cfg!(target_os = "linux") {
                extension.map_or_else(Vec::new, |extension| apps_for(extension, &desktop, trust.as_ref()))
            } else {
                Vec::new()
            };

            let (choices, listings) = identify(choices(apps, rules), extension);
            listed.push(listings);

            choices
        })
        .await
    }

    /// Opens the file `name` of the folder `path` with `choice`, and with `always` makes it the rule for the file's type
    /// (when it has one) in the settings file, after `ask` (on the blocking thread) has allowed a program the shell did not
    /// list itself and before the program starts. A program or a script is `Runnable`, and nothing is started or saved.
    pub(super) async fn open_with(
        &self,
        path: String,
        name: String,
        choice: OpenWithChoice,
        always: bool,
        ask: impl FnOnce(String) -> bool + Send + 'static,
    ) -> CommandResult<FileOpen> {
        let folder = checked(path, &name)?;
        if ops::is_runnable(&name) {
            return Ok(FileOpen::Runnable);
        }

        let extension = settings::extension(&name).map(str::to_ascii_lowercase);
        let chosen = self.chosen(choice, extension.as_deref())?;
        // A name whose extension cannot be a rule's type is opened once, whatever `always` says.
        let rule_for = extension.filter(|extension| always && settings::is_extension(extension));
        let settings = self.settings.clone();
        if rule_for.is_some() && settings.is_none() {
            return Err(CommandError::new(
                IpcErrorCode::Unsupported,
                "there is no place to keep settings on this system",
            ));
        }

        let permit = self
            .launches
            .acquire(LAUNCH_THREADS)
            .ok_or_else(|| CommandError::new(IpcErrorCode::Busy, "a program is being started; try again shortly"))?;
        let launcher = self.launcher();

        in_folder(permit, folder, move |actual| {
            let file = actual.join(&name);
            edit::check_regular(&file)?;

            let Chosen { program, args, trusted } = chosen;
            let place = launcher.reserve(&OPENER)?;
            // What is asked about, remembered, saved and started is the absolute path (and the file it is).
            let program = launcher.resolve(&program, &OPENER)?;
            // A program of the system that was listed is started as it was listed; one that is not the system's any more is
            // asked about like any other.
            let trusted = trusted && program.identity.is_empty();

            // Whatever would stop the rule from being saved is found before the user is asked.
            if let (Some(extension), Some(settings)) = (&rule_for, &settings) {
                settings::check_open_rule(settings, extension, &program.path, &args).map_err(rule_error)?;
            }

            if !trusted {
                // A settings file that cannot be read does not stop the program from opening once: only the revision it
                // keeps a refusal for is lost.
                let revision = settings
                    .as_deref()
                    .and_then(|file| settings::load_with_revision(file).ok())
                    .map_or(0, |(_, revision)| revision);
                launcher.approve(&program, &args, revision, &OPENER, ask)?;
            }

            if let (Some(extension), Some(settings)) = (&rule_for, &settings) {
                settings::add_open_rule(settings, extension, &program.path, &args).map_err(rule_error)?;
            }

            launcher.spawn(place, &program, &args, &file, &OPENER)?;

            // Started without a question and nothing recorded: what is not asked about is not allowed for anything else. Only
            // when it is saved as the rule for the type is the pair recorded (it is the system's, so it cannot be swapped),
            // so that Enter on the next file of the type does not ask. It is a best effort: with a question open it is not.
            if trusted && rule_for.is_some() {
                let _ = launcher.allow(&program, &args);
            }

            Ok(FileOpen::Opened)
        })
        .await?
        .map_err(|error| external_error(&error))
    }

    /// The program the page chose: one of the last lists by its id, for the kind of file it was listed for (`extension` is
    /// that of this file), or one typed in, which has to be one a rule could name.
    fn chosen(&self, choice: OpenWithChoice, extension: Option<&str>) -> CommandResult<Chosen> {
        let invalid = |text: &'static str| CommandError::new(IpcErrorCode::InvalidInput, text);

        match choice {
            OpenWithChoice::Listed { id } => {
                let listing = self
                    .listed
                    .get(&id)
                    .ok_or_else(|| invalid("that list of programs is out of date: open it again"))?;

                if listing.extension.as_deref() != extension {
                    return Err(invalid("that program was listed for another kind of file"));
                }

                Ok(Chosen {
                    trusted: listing.trusted && listing.source == OpenSource::App,
                    program: listing.program,
                    args: listing.args,
                })
            }
            OpenWithChoice::Typed { program, args } => {
                if let Some(problem) = settings::program_problem(&program) {
                    return Err(invalid(problem));
                }

                if args.len() > MAX_ARGS || args.iter().any(|arg| arg.len() > MAX_ARG_BYTES || arg.contains('\0')) {
                    return Err(invalid("the arguments are too many or too long"));
                }

                Ok(Chosen {
                    program,
                    args,
                    trusted: false,
                })
            }
        }
    }
}

/// What a refusal to save the rule is told as: the text of a refusal (a file that is not valid, a program that cannot be a
/// rule's) is the one it has, an error of the disk is told in words of its own.
fn rule_error(error: io::Error) -> io::Error {
    if pairpane_core::view::is_refusal(&error) {
        return error;
    }

    tracing::warn!(%error, "cannot save the rule");

    refusal(io::ErrorKind::InvalidData, "the settings file cannot be saved")
}

/// The list: the applications (the default one first, as they come), then the programs of the rules that are not among
/// the applications or each other. The ids are not made yet.
fn choices(apps: Vec<App>, rules: &[OpenRule]) -> Vec<Entry> {
    let mut seen: HashSet<(String, Vec<String>)> = HashSet::new();
    let mut list = Vec::new();

    let from_apps = apps.into_iter().map(|app| {
        (
            app.name,
            app.program,
            app.args,
            OpenSource::App,
            app.default,
            app.trusted,
        )
    });
    let from_rules = rules.iter().map(|rule| {
        let program = rule.program.trim();
        let name = Path::new(program)
            .file_name()
            .map_or_else(|| program.to_owned(), |name| name.to_string_lossy().into_owned());

        (
            name,
            program.to_owned(),
            rule.args.clone(),
            OpenSource::Rule,
            false,
            false,
        )
    });

    for (name, program, args, source, default, trusted) in from_apps.chain(from_rules) {
        // Two applications are two entries even when they start the same program; a rule is left out when it is a copy.
        let new = seen.insert((program.trim().to_owned(), args.clone())) || source == OpenSource::App;

        if new && list.len() < MAX_LISTED {
            let choice = OpenChoice {
                id: String::new(),
                name,
                program,
                args,
                source,
                default,
            };

            list.push((choice, trusted));
        }
    }

    list
}

/// Gives each choice an id of its own and says what each id stands for, for the kind of file with the extension
/// `extension`.
fn identify(entries: Vec<Entry>, extension: Option<&str>) -> (Vec<OpenChoice>, HashMap<String, Listing>) {
    let mut listings = HashMap::new();
    let mut choices = Vec::new();

    for (mut choice, trusted) in entries {
        let mut bytes = [0u8; 16];
        if getrandom::fill(&mut bytes).is_err() {
            // No random numbers: nothing is offered that could be started by a guessable id.
            return (Vec::new(), HashMap::new());
        }

        choice.id = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        listings.insert(
            choice.id.clone(),
            Listing {
                program: choice.program.clone(),
                args: choice.args.clone(),
                source: choice.source,
                trusted,
                extension: extension.map(str::to_ascii_lowercase),
            },
        );
        choices.push(choice);
    }

    (choices, listings)
}

/// The programs that open the file `name` of the folder `path`: the installed applications for its type (the one the system
/// opens it with first, on Linux) and the programs of the `open` rules, each with an id that `file_open_with` takes back. Only
/// the file's name is used.
#[tauri::command]
pub async fn file_open_with_list(
    editor: State<'_, Editor>,
    path: String,
    name: String,
) -> CommandResult<Vec<OpenChoice>> {
    editor.open_with_list(path, name).await
}

/// Opens the file `name` of the folder `path` with `choice` (an `id` of the last list, or a program and its arguments typed
/// in), and with `always`, when the file has an extension, saves it as the program for that extension in `settings.json`
/// first. A program typed in is asked about in a native dialog the first time; `runnable` for a program or a script, which
/// is not run.
#[tauri::command]
pub async fn file_open_with(
    app: AppHandle,
    editor: State<'_, Editor>,
    path: String,
    name: String,
    choice: OpenWithChoice,
    always: bool,
) -> CommandResult<FileOpen> {
    editor
        .open_with(path, name, choice, always, move |question| ask_user(&app, question))
        .await
}

// Installed applications are found by the freedesktop specifications, with Linux paths, owners and programs.
#[cfg(all(test, target_os = "linux"))]
mod tests;
#[cfg(all(test, target_os = "linux"))]
mod trust_tests;
