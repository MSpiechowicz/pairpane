//! The settings file the user edits (`settings.json` in the app's config folder): the external editor F4 starts, and
//! the programs Enter opens a file with, by file type.
//!
//! ```json
//! {
//!   "version": 2,
//!   "editor": { "program": "code", "args": ["--wait", "{file}"] },
//!   "open": [{ "types": ["pdf"], "program": "okular", "args": ["--", "{file}"] }]
//! }
//! ```
//!
//! `program` is a bare name (looked up on the `PATH`) or an absolute path; a relative path with a separator is refused.
//! In `args` an element that is exactly `{file}` is replaced by the absolute path of the file, as one argument (no
//! shell is ever involved, so nothing in a name is read as a command); with no such element the path is added last. An
//! empty `program`, or no `editor`, means the built-in editor. Each rule of `open` has `types` (extensions without a
//! dot, compared without regard to case, or `*` for any file), and the first rule a file's name matches gives the
//! program that opens it; a file no rule matches is not opened by Enter. Version 1 files (which have no `open`) are read
//! too. The file is the user's: it is read fresh each time (so an edit applies at once), only up to [`MAX_SETTINGS`], and
//! one that is not valid is an error, never a silent fallback. [`ensure`] creates it with the defaults when it is missing, to be opened in
//! the system's own program, and the one other write is [`add_open_rule`], which the "Open with" command makes.

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, Read, Write};
use std::path::Path;

use serde::Deserialize;

use crate::view::refusal;

/// The name of the file in the config folder.
pub const SETTINGS_FILE: &str = "settings.json";

/// The biggest settings file read, in bytes.
pub const MAX_SETTINGS: u64 = 64 * 1024;

/// The element of `args` that stands for the file.
const FILE_ARG: &str = "{file}";

/// The type of an open rule that matches any file.
const ANY_TYPE: &str = "*";

/// What [`ensure`] writes: no editor yet, and the way to give one.
const DEFAULT_FILE: &str =
    "{\n  \"version\": 1,\n  \"editor\": {\n    \"program\": \"\",\n    \"args\": [\"{file}\"]\n  }\n}\n";

/// The settings: what the file holds, or the defaults (no external editor) without a file.
#[derive(Debug, Default, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    version: Option<u32>,
    editor: Option<ExternalEditor>,
    /// The programs Enter opens a file with, by type; the first rule that matches a name is used.
    #[serde(default)]
    open: Vec<OpenRule>,
    /// A note the user keeps in the file: the one key besides the settings that is allowed, and it is not used.
    #[serde(rename = "$comment")]
    _comment: Option<serde_json::Value>,
}

/// The external editor F4 starts.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalEditor {
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
}

/// One program Enter opens the files of some types with.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenRule {
    /// The extensions (without the dot) the rule is for, or `*` for any file.
    pub types: Vec<String>,
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
}

impl OpenRule {
    /// Whether the rule is for a file whose extension is `extension` (`None` for a name that has none).
    fn matches(&self, extension: Option<&str>) -> bool {
        self.types
            .iter()
            .any(|kind| kind == ANY_TYPE || extension.is_some_and(|extension| kind.eq_ignore_ascii_case(extension)))
    }

    /// Why the rule cannot be used, in words for the user.
    fn problem(&self) -> Option<&'static str> {
        if let Some(problem) = program_problem(&self.program) {
            return Some(problem);
        }

        if self.types.is_empty() {
            return Some("an open rule needs at least one type");
        }

        if !self.types.iter().all(|kind| kind == ANY_TYPE || is_extension(kind)) {
            return Some("an open rule's type must be an extension without a dot, or *");
        }

        None
    }
}

/// The programs that hand a file to whatever the system has for it (they may go by its content and run it): a rule may
/// not name one, so that only a known kind of data reaches them (see the `file_open` command).
const SYSTEM_OPENERS: &[&str] = &[
    "xdg-open",
    "gio",
    "gnome-open",
    "gvfs-open",
    "kde-open",
    "kde-open5",
    "kde-open6",
    "kioclient",
    "kioclient5",
    "kioclient6",
    "exo-open",
    "mimeopen",
    "handlr",
    "open",
    "explorer",
    "rundll32",
    "start",
];

/// Whether `program` (a name or a path, `.exe` or not) is one of [`SYSTEM_OPENERS`].
fn is_system_opener(program: &str) -> bool {
    // The last part after either kind of separator, so a path of Windows is looked at the same on every system.
    let name = program.trim().rsplit(['/', '\\']).next().unwrap_or_default();
    // Any case: Windows finds `explorer.Exe` all the same.
    let name = match name.len().checked_sub(4) {
        Some(stem) if name.is_char_boundary(stem) && name[stem..].eq_ignore_ascii_case(".exe") => &name[..stem],
        _ => name,
    };

    SYSTEM_OPENERS.iter().any(|opener| opener.eq_ignore_ascii_case(name))
}

/// Why `program` cannot be the program of an open rule, in words for the user: it must be a name or an absolute path, and
/// not the system's opener. `None` when it can.
pub fn program_problem(program: &str) -> Option<&'static str> {
    if program.trim().is_empty() || !program_fits(program) {
        return Some("an open rule's program must be a name or an absolute path");
    }

    if is_system_opener(program) {
        return Some("an open rule cannot name the system's opener: it would open any file, and could run one");
    }

    None
}

/// The text after the last dot of a file name; none for a name without a dot, with only a leading one (`.bashrc`) or
/// with nothing after the last.
pub fn extension(name: &str) -> Option<&str> {
    match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() && !extension.is_empty() => Some(extension),
        _ => None,
    }
}

/// Whether `kind` can be an extension: not empty, and no dot, separator, NUL or `*` (which stands for any file only on its
/// own, so `**` is a typo, not a pattern).
pub fn is_extension(kind: &str) -> bool {
    !kind.is_empty() && !kind.contains(['.', '/', '\\', '\0', '*'])
}

impl Settings {
    /// The rule that opens the file called `file_name`: the first one that has its extension (in any case) among its
    /// types, or `*`. A name without an extension is matched by `*` only.
    pub fn open_rule(&self, file_name: &str) -> Option<&OpenRule> {
        let extension = extension(file_name);

        self.open.iter().find(|rule| rule.matches(extension))
    }

    /// The open rules, in the order they are tried.
    pub fn open_rules(&self) -> &[OpenRule] {
        &self.open
    }

    /// The external editor, or `None` when there is none (no `editor`, or an empty `program`): the built-in editor
    /// then opens.
    pub fn editor(&self) -> Option<&ExternalEditor> {
        self.editor.as_ref().filter(|editor| !editor.program.trim().is_empty())
    }
}

fn invalid() -> io::Error {
    refusal(io::ErrorKind::InvalidInput, "the settings file is not valid")
}

/// A settings file that is there and cannot be read (no permission and so on); the system's wording is for the log.
fn unreadable(error: &io::Error) -> io::Error {
    tracing::debug!(%error, "the settings file cannot be read");

    refusal(io::ErrorKind::InvalidData, "the settings file cannot be read")
}

/// Opens the settings file for reading, following a link (a settings file kept in a dotfiles folder). A pipe that is
/// there instead is never waited on (the open does not block) and a terminal is never taken; what it is is checked on
/// the handle.
#[cfg(unix)]
fn open_file(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;

    let flags = (rustix::fs::OFlags::NONBLOCK | rustix::fs::OFlags::NOCTTY).bits();

    OpenOptions::new().read(true).custom_flags(flags as i32).open(path)
}

#[cfg(not(unix))]
fn open_file(path: &Path) -> io::Result<File> {
    File::open(path)
}

/// Whether `program` is a bare name (to be looked up on the `PATH`): one plain name, no folder part. On Windows (`windows`)
/// a `:` is refused too, because `C:evil.exe` is a name in the current folder of the drive `C`, and a name with a stream
/// (`a.exe:b`) is not a program name. It is a function of the text so that it is tested on every system.
fn is_bare_name(program: &str, windows: bool) -> bool {
    let separators: &[char] = if windows { &['/', '\\'] } else { &['/'] };

    !program.is_empty()
        && program != "."
        && program != ".."
        && !program.contains(separators)
        && !(windows && program.contains(':'))
}

/// Whether `program` is a bare name or an absolute path.
fn program_fits(program: &str) -> bool {
    !program.contains('\0') && (is_bare_name(program, cfg!(windows)) || Path::new(program).is_absolute())
}

/// Reads the settings file at `path`; a missing file is the defaults. A file of more than [`MAX_SETTINGS`], not JSON,
/// with an unknown field (but `$comment`) at the top, in `editor` or in a rule, or of a version other than 1 or 2 is
/// refused as not valid (what is wrong goes to the log, never to the caller). So is an editor program that is neither a
/// name nor an absolute path, and an open rule without a usable program or types (each told in words). A file that
/// cannot be read at all (no permission) is told so.
pub fn load(path: &Path) -> io::Result<Settings> {
    load_with_revision(path).map(|(settings, _)| settings)
}

/// [`load`], and the revision of the file that was read: a number that is the same for the same bytes and (but for a
/// collision) another for others, which only compares within one run. It lets a caller remember something about the file
/// until it changes. A missing file has a revision of its own.
pub fn load_with_revision(path: &Path) -> io::Result<(Settings, u64)> {
    let Some(bytes) = read_bytes(path)? else {
        return Ok((Settings::default(), 0));
    };

    let mut hasher = DefaultHasher::new();
    bytes.hash(&mut hasher);
    // Never 0, which is the revision of a missing file.
    let revision = hasher.finish() | 1;

    // A byte order mark is not JSON, but an editor may have added one; it is not part of the settings.
    let without_bom = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
    let settings: Settings = serde_json::from_slice(without_bom).map_err(|error| {
        tracing::debug!(%error, "the settings file cannot be read");

        invalid()
    })?;

    Ok((validate(settings)?, revision))
}

/// Parses and checks settings text — what the built-in editor's save of the settings file goes through, so a buffer
/// can never leave the file unreadable: the same rules and the same fixed texts as [`load_with_revision`], and never
/// the parser's own words (they hold no path, but they are not ours).
pub fn parse(text: &str) -> io::Result<Settings> {
    let settings: Settings = serde_json::from_str(text).map_err(|error| {
        tracing::debug!(%error, "the settings text cannot be read");

        invalid()
    })?;

    validate(settings)
}

/// The checks every settings goes through, read from the file or typed in the editor: the version, the editor
/// program, the open rules.
fn validate(settings: Settings) -> io::Result<Settings> {
    if settings.version.is_some_and(|version| !matches!(version, 1 | 2)) {
        tracing::debug!("the settings file has another version");

        return Err(invalid());
    }

    if settings.editor().is_some_and(|editor| !program_fits(&editor.program)) {
        return Err(refusal(
            io::ErrorKind::InvalidInput,
            "the editor program must be a name or an absolute path",
        ));
    }

    if let Some(problem) = settings.open.iter().find_map(OpenRule::problem) {
        return Err(refusal(io::ErrorKind::InvalidInput, problem));
    }

    Ok(settings)
}

/// The bytes of the settings file, or `None` when it is missing. A file of more than [`MAX_SETTINGS`], and one that is
/// not a regular file (a folder, a pipe), is refused as not valid; one that cannot be read is told so.
fn read_bytes(path: &Path) -> io::Result<Option<Vec<u8>>> {
    let file = match open_file(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(unreadable(&error)),
    };

    // Asked of the handle that is read: what is not a file (a folder, a pipe) is not settings.
    if !file.metadata().map_err(|error| unreadable(&error))?.is_file() {
        return Err(invalid());
    }

    let mut bytes = Vec::new();
    file.take(MAX_SETTINGS + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| unreadable(&error))?;
    if bytes.len() as u64 > MAX_SETTINGS {
        tracing::debug!("the settings file is too big");

        return Err(invalid());
    }

    Ok(Some(bytes))
}

/// Creates the settings file with the defaults when it is missing (and its folder); one that is there is left alone.
pub fn ensure(path: &Path) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }

    match OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(mut file) => file.write_all(DEFAULT_FILE.as_bytes()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error),
    }
}

/// The program and the arguments to start for `file`, an absolute path, as the external editor is started: see
/// [`command_line`].
pub fn argv(editor: &ExternalEditor, file: &Path) -> (OsString, Vec<OsString>) {
    command_line(&editor.program, &editor.args, file)
}

/// The program and the arguments to start for `file`, an absolute path: the `args` with `{file}` as the path (the path
/// last when there is none).
pub fn command_line(program: &str, args: &[String], file: &Path) -> (OsString, Vec<OsString>) {
    let mut line: Vec<OsString> = args
        .iter()
        .map(|arg| {
            if arg == FILE_ARG {
                file.as_os_str().to_owned()
            } else {
                OsString::from(arg)
            }
        })
        .collect();

    if !args.iter().any(|arg| arg == FILE_ARG) {
        line.push(file.as_os_str().to_owned());
    }

    (OsString::from(program.trim()), line)
}

mod write;
pub use write::{add_open_rule, check_open_rule};

#[cfg(test)]
mod tests;
#[cfg(test)]
mod write_tests;
