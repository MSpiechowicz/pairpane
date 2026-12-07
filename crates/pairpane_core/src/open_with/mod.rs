//! The applications that can open a file, from the files of the desktop (Linux and the other systems that follow the
//! freedesktop.org specifications): the type from the file's extension (shared-mime-info), the applications from the
//! desktop entries of the data folders, and the one the user opens the type with from `mimeapps.list`.
//!
//! Only what the files say is used and only the file's name is looked at: nothing is run, and the file is never read, so
//! what it holds cannot change what is offered. The work is bounded (see [`MAX_ENTRY_FILES`]): a folder with a million
//! desktop files costs no more than the cap.

mod desktop;
mod dirs;
mod exec;
mod mime;
mod mimeapps;
mod safe;
mod trust;

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

pub use dirs::Dirs;
use mime::Types;
use mimeapps::Preferences;
pub use trust::{SYSTEM_BIN_DIRS, SystemTrust, Trust, closed_to_all_but_root};

/// The most desktop files read in all.
const MAX_ENTRY_FILES: usize = 4000;

/// The biggest desktop file or `mimeapps.list` read, in bytes.
const MAX_ENTRY_BYTES: u64 = 64 * 1024;

/// The deepest folder of `applications` looked into (vendors keep entries in folders).
const MAX_DEPTH: usize = 4;

/// The most applications listed for one type.
pub const MAX_APPS: usize = 64;

/// An application that opens a type of file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct App {
    /// The name of its desktop file, the way `mimeapps.list` names it.
    pub id: String,
    pub name: String,
    /// What the entry runs: for a [`trusted`](Self::trusted) application the absolute path of the program the system has
    /// (a bare name is looked for in [`SYSTEM_BIN_DIRS`] only), else what the entry says.
    pub program: String,
    /// The arguments, with `{file}` for the file.
    pub args: Vec<String>,
    /// Whether it is the one the type is opened with.
    pub default: bool,
    /// Whether nothing this user can write decided that this application opens this type and what it runs: its desktop
    /// file, its program and the file that gave the type are all the system's (see [`Trust`]), the type is data that is
    /// shown or played and not something that runs (see the `safe` module), the program is no interpreter or launcher, and,
    /// for a `flatpak` program, no option changes the sandbox. Only such an application may be started without asking.
    pub trusted: bool,
}

/// The applications that open files with the extension `extension` (any case), the default one first and the others by
/// name. An entry of a folder that comes first hides one of the same name in a later folder, even when it is left out
/// (hidden, or for a terminal), as the specification says. Nothing for an extension no type is known for. `trust` says
/// which files are the system's.
pub fn apps_for(extension: &str, dirs: &Dirs, trust: &dyn Trust) -> Vec<App> {
    let types = mime::types_of(dirs, trust, extension);
    if types.all.is_empty() {
        return Vec::new();
    }

    let preferences = mimeapps::preferences(&dirs.mimeapps_files(), &types.all);
    let safe = safe::is_safe(&types.trusted_base, &types.trusted);
    let mut apps = installed(&dirs.application_folders(), &types, safe, &preferences, trust);

    mark_default(&mut apps, &preferences);
    apps.sort_by_cached_key(|app| (!app.default, app.name.to_lowercase(), app.id.clone()));
    apps.truncate(MAX_APPS);

    apps
}

/// The applications of the desktop entries in `folders` (the first having the last word) that list one of the types, or
/// that `mimeapps.list` associates with them, and that it does not take away.
fn installed(folders: &[PathBuf], types: &Types, safe: bool, preferences: &Preferences, trust: &dyn Trust) -> Vec<App> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut apps = Vec::new();
    let mut budget = MAX_ENTRY_FILES;

    for folder in folders {
        for (id, file) in entry_files(folder, &mut budget) {
            if !seen.insert(id.clone()) || preferences.removed.contains(&id) {
                continue;
            }

            let Some(text) = read_text(&file, MAX_ENTRY_BYTES) else {
                continue;
            };

            let Some(app) = desktop::parse(&text, try_exec_installed) else {
                continue;
            };

            let lists = |kinds: &[String]| app.mime_types.iter().any(|kind| kinds.contains(kind));
            if !lists(&types.all) && !preferences.added.contains(&id) {
                continue;
            }

            let (program, trusted) = if safe && lists(&types.trusted) && trust.is_system(&file) {
                judged(&app.program, &app.args, trust)
            } else {
                (app.program.clone(), false)
            };

            apps.push(App {
                id,
                name: app.name,
                program,
                args: app.args,
                default: false,
                trusted,
            });
        }
    }

    apps
}

/// The program an entry runs, as the application is to run it, and whether the system owns it: a bare name is looked for in
/// the system's folders only, and the first file found counts (a later one is not what a lookup would find).
fn judged(program: &str, args: &[String], trust: &dyn Trust) -> (String, bool) {
    let path = if Path::new(program).is_absolute() {
        Some(PathBuf::from(program))
    } else {
        trust
            .bin_dirs()
            .into_iter()
            .map(|folder| folder.join(program))
            .find(|path| path.is_file())
    };

    let Some(path) = path.filter(|path| trust.is_system(path)) else {
        return (program.to_owned(), false);
    };

    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let trusted = !is_interpreter(&name) && (name != "flatpak" || desktop::keeps_sandbox(args));

    (path.to_string_lossy().into_owned(), trusted)
}

/// Programs that run what they are given (a script, a launcher, a terminal): an entry that starts one may be listed, but not
/// started without asking.
const INTERPRETERS: &[&str] = &[
    "python",
    "python3",
    "perl",
    "node",
    "ruby",
    "lua",
    "php",
    "gtk-launch",
    "gtk4-launch",
    "dex",
    "systemd-run",
    "x-terminal-emulator",
    "xterm",
    "konsole",
    "gnome-terminal",
];

/// Whether the program called `name` (lower case) is one of [`INTERPRETERS`], with or without a version (`python3.12`).
fn is_interpreter(name: &str) -> bool {
    let bare = name.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');

    INTERPRETERS.iter().any(|known| *known == name || *known == bare)
}

/// Marks the application the `mimeapps.list` files name first (the first one that is listed).
fn mark_default(apps: &mut [App], preferences: &Preferences) {
    let first = preferences
        .default
        .iter()
        .find_map(|id| apps.iter().position(|app| app.id == *id));

    if let Some(at) = first {
        apps[at].default = true;
    }
}

/// The `.desktop` files under `folder` with their ids (the path under the folder with `/` made `-`), in the order of their
/// names, to `budget` files in all.
fn entry_files(folder: &Path, budget: &mut usize) -> Vec<(String, PathBuf)> {
    let mut found = Vec::new();

    collect(folder, "", 0, budget, &mut found);

    found
}

fn collect(folder: &Path, prefix: &str, depth: usize, budget: &mut usize, found: &mut Vec<(String, PathBuf)>) {
    let Ok(listing) = fs::read_dir(folder) else {
        return;
    };

    let mut entries: Vec<_> = listing.flatten().collect();
    entries.sort_by_key(fs::DirEntry::file_name);

    for entry in entries {
        let name = entry.file_name().to_string_lossy().into_owned();

        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            if depth < MAX_DEPTH {
                collect(&entry.path(), &format!("{prefix}{name}-"), depth + 1, budget, found);
            }
        } else if name.ends_with(".desktop") {
            if *budget == 0 {
                return;
            }

            *budget -= 1;
            found.push((format!("{prefix}{name}"), entry.path()));
        }
    }
}

/// The text of `path` up to `cap` bytes, or `None` when it cannot be read, is not a regular file or is longer.
fn read_text(path: &Path, cap: u64) -> Option<String> {
    // Looked at before it is opened: a pipe in a folder of entries would be waited on.
    if !fs::metadata(path).ok()?.is_file() {
        return None;
    }

    let file = File::open(path).ok()?;

    let mut bytes = Vec::new();
    file.take(cap + 1).read_to_end(&mut bytes).ok()?;

    (bytes.len() as u64 <= cap).then(|| String::from_utf8_lossy(&bytes).into_owned())
}

/// Whether the program of a `TryExec` is there: an absolute path that is a file, or a name in a folder of the `PATH`.
fn try_exec_installed(program: &str) -> bool {
    let path = Path::new(program);

    if path.is_absolute() {
        return path.is_file();
    }

    if program.is_empty() || program.contains('/') {
        return false;
    }

    std::env::var_os("PATH")
        .is_some_and(|folders| std::env::split_paths(&folders).any(|folder| folder.join(program).is_file()))
}

// Installed applications are found by the freedesktop specifications, with Linux paths and owners.
#[cfg(all(test, target_os = "linux"))]
mod tests;
