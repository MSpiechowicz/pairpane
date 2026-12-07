//! Starting a program of the settings on a file: the external editor F4 starts, and the program Enter opens a file with.
//!
//! Both are started the same way: by argument vector, never through a shell, with input and output closed and in the
//! user's home folder, once the user has allowed that program with those arguments in this run (see [`approval`]). A
//! thread waits for the program so that it never lingers as a zombie, and no more than [`MAX_RUNNING`] run at once.
//!
//! [`approval`]: super::approval

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

use pairpane_core::edit;
use pairpane_core::model::ExternalEdit;
use pairpane_core::open_with::Trust;
use pairpane_core::settings;
use pairpane_core::view::refusal;

use super::approval::{Approved, Verdict};
use crate::commands::limit::{Permit, ThreadCap};

/// Programs that may run at once; another start is told the app is busy until one has ended.
pub(super) const MAX_RUNNING: usize = 8;

/// What the page is told when a program cannot be started, in the words of what it is for.
pub(super) struct Words {
    /// The user did not allow it (a refusal of the dialog, or a command line too long to show whole). The error is
    /// `invalidInput`, not `forbidden`: a `forbidden` error is shown with a generic text, and the user is to be told what
    /// was refused.
    pub(super) not_allowed: &'static str,
    pub(super) too_many: &'static str,
    pub(super) not_started: &'static str,
}

/// The words for the external editor.
pub(super) const EDITOR: Words = Words {
    not_allowed: "the external editor was not allowed",
    too_many: "too many external editors are running",
    not_started: "the external editor could not be started",
};

/// The words for the program Enter opens a file with.
pub(super) const OPENER: Words = Words {
    not_allowed: "the program was not allowed",
    too_many: "too many programs are running",
    not_started: "the program could not be started",
};

/// What starting a program needs from the editor.
pub(super) struct Launcher {
    approved: Arc<Approved>,
    running: ThreadCap,
    /// Which programs are the system's, whose file nobody but root can change.
    trust: Arc<dyn Trust>,
}

/// A program as it is to be started: its absolute path, and who may have changed it. For a program of the system the
/// identity is empty (the path says it all). For any other it is the real path of the file and what the file system says of it
/// (device, inode, size, change times), so a program that is replaced or rewritten is not the one the user allowed: it is asked
/// about again, whatever the path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Resolved {
    pub path: String,
    pub identity: String,
}

impl Launcher {
    pub(super) fn new(approved: Arc<Approved>, running: ThreadCap, trust: Arc<dyn Trust>) -> Self {
        Self {
            approved,
            running,
            trust,
        }
    }

    /// Starts the external editor of the settings at `settings` on `file`, an absolute path, once the user has allowed it
    /// (see [`start`](Self::start)); `NotConfigured` when the settings have none.
    pub(super) fn launch(
        &self,
        settings: &Path,
        file: &Path,
        ask: impl FnOnce(String) -> bool,
    ) -> io::Result<ExternalEdit> {
        let (loaded, revision) = settings::load_with_revision(settings)?;
        let Some(editor) = loaded.editor() else {
            return Ok(ExternalEdit::NotConfigured);
        };

        edit::check_regular(file)?;
        self.start(&editor.program, &editor.args, revision, file, &EDITOR, ask)?;

        Ok(ExternalEdit::Launched)
    }

    /// Starts `program` with the argument template `args` on `file`, an absolute path, once the user has allowed that pair
    /// (`revision` is that of the settings file they stand in) and fewer than [`MAX_RUNNING`] programs run. A bare name is
    /// looked for on the `PATH` now (see [`resolve`](Self::resolve)): what is asked about, remembered and started is the
    /// path found. A thread waits for it to end, so it leaves no zombie, and the program is never waited on here: it may
    /// run for hours.
    pub(super) fn start(
        &self,
        program: &str,
        args: &[String],
        revision: u64,
        file: &Path,
        words: &Words,
        ask: impl FnOnce(String) -> bool,
    ) -> io::Result<()> {
        let place = self.reserve(words)?;
        let program = self.resolve(program, words)?;
        self.approve(&program, args, revision, words, ask)?;

        self.spawn(place, &program, args, file, words)
    }

    /// The program as an absolute path with its identity: one that is absolute is as it is, a bare name is the first file of
    /// that name in a folder of the `PATH`, as a start would find it. What the user allows is that path and that file, not
    /// the name, so a program put earlier on the `PATH` later, or one that is replaced, is another program, and is asked
    /// about. A name nothing is found for, and a file that cannot be looked at, cannot be started.
    pub(super) fn resolve(&self, program: &str, words: &Words) -> io::Result<Resolved> {
        let not_started = || refusal(io::ErrorKind::Other, words.not_started);

        let path = resolve_program(program, std::env::var_os("PATH").as_deref()).ok_or_else(not_started)?;
        let identity = file_identity(&path, self.trust.as_ref()).map_err(|error| {
            tracing::debug!(%error, "cannot look at the program");

            not_started()
        })?;

        Ok(Resolved { path, identity })
    }

    /// A place for one more running program; the app is busy when [`MAX_RUNNING`] run.
    pub(super) fn reserve(&self, words: &Words) -> io::Result<Permit> {
        self.running
            .acquire(MAX_RUNNING)
            .ok_or_else(|| refusal(io::ErrorKind::WouldBlock, words.too_many))
    }

    /// Whether the user allows `program` with `args` (see [`Approved::allows`]): the user is asked when it was not allowed
    /// before, and an error says why it is not to run.
    pub(super) fn approve(
        &self,
        program: &Resolved,
        args: &[String],
        revision: u64,
        words: &Words,
        ask: impl FnOnce(String) -> bool,
    ) -> io::Result<()> {
        match self
            .approved
            .allows(&program.path, &program.identity, args, revision, ask)
        {
            Verdict::Allowed => Ok(()),
            Verdict::Refused => Err(refusal(io::ErrorKind::PermissionDenied, words.not_allowed)),
            Verdict::Busy => Err(refusal(io::ErrorKind::WouldBlock, "another question is open")),
        }
    }

    /// Records `program` with `args` as allowed, without asking: only for a program of the system (an empty identity), which
    /// is started from a list of applications the shell made itself and then saved as the program for a type. An error while
    /// another question is open.
    pub(super) fn allow(&self, program: &Resolved, args: &[String]) -> io::Result<()> {
        match self.approved.allow(&program.path, &program.identity, args) {
            Verdict::Busy => Err(refusal(io::ErrorKind::WouldBlock, "another question is open")),
            _ => Ok(()),
        }
    }

    /// Starts `program` on `file` in the `place` [`reserve`](Self::reserve) gave, which a thread holds until the program
    /// ends. It is not asked about: see [`approve`](Self::approve). The file is looked at once more right before it is
    /// started, and is not started when it is another than the one that was allowed. What remains is the moment between that
    /// look and the system starting the file: a program that is replaced in that moment (by something that can write its
    /// folder) is started once, as the program that was allowed; it is asked about at the next start.
    pub(super) fn spawn(
        &self,
        place: Permit,
        program: &Resolved,
        args: &[String],
        file: &Path,
        words: &Words,
    ) -> io::Result<()> {
        let unchanged = file_identity(&program.path, self.trust.as_ref()).is_ok_and(|now| now == program.identity);
        if !unchanged {
            return Err(refusal(io::ErrorKind::PermissionDenied, words.not_allowed));
        }

        let mut command = command(&program.path, args, file);
        let mut child = pairpane_core::process::spawn(&mut command).map_err(|error| {
            tracing::warn!(%error, "cannot start the program");

            refusal(io::ErrorKind::Other, words.not_started)
        })?;

        let waiter = std::thread::Builder::new()
            .name("pairpane-editor-wait".to_owned())
            .spawn(move || {
                // The place is given back when the program ends.
                let _place = place;
                child.wait().ok();
            });
        if let Err(error) = waiter {
            tracing::warn!(%error, "cannot wait for the program");
        }

        Ok(())
    }
}

/// The identity of the program at `path` (see [`Resolved`]): empty when it is the system's, which `trust` says by the real
/// file and every folder above it; else the real path and the file's device, inode, size and the times it was changed.
fn file_identity(path: &str, trust: &dyn Trust) -> io::Result<String> {
    let real = std::fs::canonicalize(path)?;
    if trust.is_system(Path::new(path)) {
        return Ok(String::new());
    }

    let meta = std::fs::metadata(&real)?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;

        Ok(format!(
            "{}|{}|{}|{}|{}.{}|{}.{}",
            real.display(),
            meta.dev(),
            meta.ino(),
            meta.len(),
            meta.mtime(),
            meta.mtime_nsec(),
            meta.ctime(),
            meta.ctime_nsec()
        ))
    }

    // Elsewhere nothing the user cannot set changes when a file is rewritten in place (the modification time can be put
    // back, and the size kept): what the file holds is its identity.
    #[cfg(not(unix))]
    {
        Ok(format!("{}|{}|{}", real.display(), meta.len(), content_digest(&real)?))
    }
}

/// The SHA-256 of what the file at `path` holds, in hex: the identity of a program where its metadata cannot be one.
#[cfg_attr(
    unix,
    allow(dead_code, reason = "the identity of a program off Unix; tested everywhere")
)]
fn content_digest(path: &Path) -> io::Result<String> {
    use sha2_11::{Digest, Sha256};

    use std::io::Read as _;

    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut chunk = vec![0_u8; 64 * 1024];
    loop {
        let read = file.read(&mut chunk)?;
        if read == 0 {
            break;
        }
        hasher.update(&chunk[..read]);
    }

    Ok(hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect())
}

/// The absolute path `program` stands for: itself when it is absolute (not looked at), else the first regular file of that
/// name in the folders of `path` (the `PATH`), which is `None` when there is none. A name with a separator that is not
/// absolute is nothing.
///
/// [`can_run`] decides what counts: a file that cannot be started is passed over.
pub(super) fn resolve_program(program: &str, path: Option<&std::ffi::OsStr>) -> Option<String> {
    let program = program.trim();

    if Path::new(program).is_absolute() {
        return Some(program.to_owned());
    }

    if program.is_empty() || program.contains(['/', '\\', '\0']) {
        return None;
    }

    std::env::split_paths(path?)
        .filter(|folder| folder.is_absolute())
        .flat_map(|folder| {
            let plain = folder.join(program);
            // On Windows `name.exe` first, as `Command` did: a tool may keep a script without an extension next to its
            // program (VS Code's `bin\code`), which Windows cannot start.
            if cfg!(windows) {
                vec![folder.join(format!("{program}.exe")), plain]
            } else {
                vec![plain]
            }
        })
        .find(|candidate| can_run(candidate))
        .map(|found| found.to_string_lossy().into_owned())
}

/// Whether `candidate` is a file that may be started: on Unix one with an execute bit, as a shell looks for it.
fn can_run(candidate: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        std::fs::metadata(candidate).is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        candidate.is_file()
    }
}

/// The command that starts `program` on `file`: no input or output, in [`start_folder`], and without the AppImage's
/// variables, because a program that loaded the AppImage's libraries in place of its own could fail.
pub(super) fn command(program: &str, args: &[String], file: &Path) -> Command {
    let (program, args) = settings::command_line(program, args, file);

    let mut command = Command::new(program);
    pairpane_core::shell::apply_appimage_env(&mut command);
    command
        .args(args)
        .current_dir(start_folder())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    command
}

/// The folder a program starts in: the user's home, or the root when there is none, never the app's own.
fn start_folder() -> PathBuf {
    std::env::home_dir()
        .filter(|home| home.is_dir())
        .unwrap_or_else(|| PathBuf::from(std::path::MAIN_SEPARATOR_STR))
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use super::*;

    fn path_of(folders: &[&Path]) -> OsString {
        std::env::join_paths(folders).expect("a path")
    }

    /// Writes a program `file` that may be started. Unix only: only the Unix tests set the executable bit.
    #[cfg(unix)]
    fn program_at(file: &Path) {
        std::fs::write(file, "x").expect("write");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        }
    }

    // Unix only: the absolute path checked at the end is a Unix path.
    #[cfg(unix)]
    #[test]
    fn a_bare_name_is_the_first_file_of_that_name_on_the_path_and_an_absolute_path_is_itself() {
        let early = tempfile::tempdir().expect("folder");
        let late = tempfile::tempdir().expect("folder");
        program_at(&late.path().join("tool"));
        let path = path_of(&[early.path(), late.path()]);

        assert_eq!(
            resolve_program(" tool ", Some(&path)),
            Some(late.path().join("tool").to_string_lossy().into_owned())
        );

        // Something put earlier on the path later is another program: the path found is another.
        program_at(&early.path().join("tool"));
        assert_eq!(
            resolve_program("tool", Some(&path)),
            Some(early.path().join("tool").to_string_lossy().into_owned())
        );

        assert_eq!(
            resolve_program("/opt/none/tool", Some(&path)),
            Some("/opt/none/tool".to_owned())
        );
    }

    #[test]
    fn a_name_nothing_is_found_for_or_that_is_no_plain_name_is_none() {
        let folder = tempfile::tempdir().expect("folder");
        std::fs::create_dir(folder.path().join("adir")).expect("make");
        let path = path_of(&[folder.path()]);

        for program in ["missing", "adir", "", "  ", "a/b", "../x"] {
            assert_eq!(resolve_program(program, Some(&path)), None, "{program:?}");
        }
        assert_eq!(resolve_program("tool", None), None);
    }

    #[test]
    fn what_a_file_holds_is_its_digest_and_a_rewrite_of_the_same_size_is_another() {
        let folder = tempfile::tempdir().expect("folder");
        let file = folder.path().join("tool");
        std::fs::write(&file, "aaaa").expect("write");
        let before = content_digest(&file).expect("digest");

        std::fs::write(&file, "bbbb").expect("write");

        assert_ne!(content_digest(&file).expect("digest"), before);
        assert_eq!(before.len(), 64);
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_cannot_be_started_is_passed_over_as_a_shell_would() {
        let early = tempfile::tempdir().expect("folder");
        let late = tempfile::tempdir().expect("folder");
        std::fs::write(early.path().join("tool"), "not a program").expect("write");
        program_at(&late.path().join("tool"));

        assert_eq!(
            resolve_program("tool", Some(&path_of(&[early.path(), late.path()]))),
            Some(late.path().join("tool").to_string_lossy().into_owned())
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_program_that_is_not_the_one_that_was_allowed_is_not_started() {
        use pairpane_core::open_with::SystemTrust;

        let folder = tempfile::tempdir().expect("folder");
        let program = folder.path().join("tool");
        std::fs::write(&program, "x").expect("write");
        let launcher = Launcher::new(Arc::default(), ThreadCap::default(), Arc::new(SystemTrust::new()));
        let path = program.to_string_lossy().into_owned();
        let identity = file_identity(&path, &SystemTrust::new()).expect("identity");
        assert!(!identity.is_empty(), "a file of the user is not the system's");

        // The file is replaced after it was looked at.
        std::fs::write(&program, "another one").expect("write");
        let place = launcher.reserve(&OPENER).expect("a place");
        let moved = Resolved { path, identity };
        let error = launcher
            .spawn(place, &moved, &[], &folder.path().join("a.txt"), &OPENER)
            .expect_err("not started");

        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    }
}
