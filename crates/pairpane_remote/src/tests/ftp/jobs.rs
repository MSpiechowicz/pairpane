//! What the tests of downloads share: an engine whose events are kept, and the folder downloads go to.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pairpane_core::model::{Answer, ConflictInfo, ControlAction, JobId, OpKind, OpsEvent, Outcome};
use pairpane_core::ops::{Engine, Request};
use pairpane_core::vfs::RemoteFs;
use pretty_assertions::assert_eq;
use tempfile::TempDir;

use crate::test_server::ftp::{Payload, Script, ScriptServer};
use crate::tests::down_rig::{Ended, tree, wait_until};
use crate::tests::path;
use crate::tests::transfer_fs::pattern;
use crate::tests::up_rig::{put_below, upload_of};

/// An engine and the folder of this computer that its jobs work in.
pub(super) struct Jobs {
    pub(super) engine: Engine,
    pub(super) local: TempDir,
    seen: Arc<Mutex<Vec<OpsEvent>>>,
}

impl Jobs {
    pub(super) fn new() -> Self {
        let engine = Engine::new();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let kept = Arc::clone(&seen);

        engine.set_sink(Arc::new(move |event| kept.lock().expect("events").push(event)));

        Self {
            engine,
            local: tempfile::tempdir().expect("temp dir"),
            seen,
        }
    }

    /// A download of `names` of the server folder `dir` into the local folder.
    pub(super) fn download(&self, kind: OpKind, fs: &Arc<dyn RemoteFs>, dir: &str, names: &[&str]) -> Request {
        Request::download(
            kind,
            Arc::clone(fs),
            path(dir),
            names.iter().map(|name| (*name).to_owned()).collect(),
            self.local.path().to_owned(),
            false,
        )
    }

    /// An upload of `names` of the local folder into the server folder `to`.
    pub(super) fn upload(&self, kind: OpKind, fs: &Arc<dyn RemoteFs>, to: &str, names: &[&str]) -> Request {
        upload_of(kind, self.local.path(), fs, to, names)
    }

    /// Makes the file `name` (below the local folder) with `content`, and the folders above it.
    pub(super) fn put_local(&self, name: &str, content: &[u8]) -> PathBuf {
        put_below(self.local.path(), name, content)
    }

    pub(super) fn start(&self, request: Request) -> JobId {
        self.engine.submit(request).expect("accepted")
    }

    /// Runs `request` to its end.
    pub(super) fn run(&self, request: Request) -> Ended {
        let job = self.start(request);

        self.ended(job)
    }

    fn find<T>(&self, found: impl Fn(&OpsEvent) -> Option<T>) -> Option<T> {
        self.seen.lock().expect("events").iter().find_map(found)
    }

    /// Waits for the end of `job`.
    pub(super) fn ended(&self, job: JobId) -> Ended {
        let ended = |event: &OpsEvent| match event {
            OpsEvent::Ended {
                id,
                outcome,
                skipped,
                errors,
                ..
            } if *id == job => Some(Ended {
                outcome: outcome.clone(),
                skipped: *skipped,
                errors: errors.clone(),
            }),
            _ => None,
        };

        wait_until("the end of the job", || self.find(ended).is_some());

        self.find(ended).expect("an end")
    }

    /// Waits for the question `job` asks about a name that is there already.
    pub(super) fn conflict(&self, job: JobId) -> ConflictInfo {
        let asked = |event: &OpsEvent| match event {
            OpsEvent::Conflict { conflict } if conflict.job == job => Some(conflict.clone()),
            _ => None,
        };

        wait_until("a question", || self.find(asked).is_some());

        self.find(asked).expect("a question")
    }

    pub(super) fn answer(&self, conflict: &ConflictInfo, answer: Answer) {
        self.engine
            .answer(conflict.job, conflict.question, answer, false)
            .expect("an open question");
    }

    pub(super) fn cancel(&self, job: JobId) {
        self.engine.control(job, ControlAction::Cancel).expect("a known job");
    }

    /// What the local folder holds, relative and sorted (folders with a `/`).
    pub(super) fn local_tree(&self) -> Vec<String> {
        tree(self.local.path())
    }

    pub(super) fn local(&self, name: &str) -> PathBuf {
        self.local.path().join(name)
    }
}

impl Drop for Jobs {
    fn drop(&mut self) {
        // The jobs end (and clean up) before the pool and the servers are dropped.
        self.engine.shutdown(Duration::from_secs(5));
    }
}

/// A scripted server with the file `big.bin` of 5 MiB that goes silent after the first MiB, and lists it (it has no `MLST`,
/// and says of every name but `big.bin` that it is not there: the engine's look at the name of its probe must find nothing).
pub(super) fn stalling_server() -> ScriptServer {
    Script::new()
        .features(&["EPSV", "SIZE", "MDTM"])
        .only_names(&["big.bin"])
        .listing("-rw-r--r-- 1 u g 5242880 Jan 01 2024 big.bin\r\n")
        .file(Payload::Repeat {
            line: vec![b'x'; 1024],
            times: 5 * 1024,
        })
        .stall_data_after(1 << 20)
        .start()
}

/// Waits until a job is in the middle of the file of [`stalling_server`]: the server was asked for the file, and some of it
/// is on this computer.
///
/// Not by the number of data connections: the listing that the job asks for first is one too, and the file's is the second,
/// so a wait for exactly one is satisfied (or missed) by where the job is in its first steps. The folder also holds the
/// empty probe file the job makes first (see `down`): what counts is a file with bytes in it. Its size is asked of the file
/// itself, as the entry of a listing of the folder may show an older size for a file that is open.
pub(super) fn wait_in_the_file(server: &ScriptServer, jobs: &Jobs) {
    wait_until("the file to be on its way", || {
        server.commands().iter().any(|command| command.starts_with("RETR")) && some_of_it_is_here(jobs.local.path())
    });
}

/// Whether `dir` holds a file (other than the probe of a job) that has bytes in it.
fn some_of_it_is_here(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|entries| {
        entries.filter_map(Result::ok).any(|entry| {
            !entry.file_name().to_string_lossy().ends_with("-probe")
                && std::fs::metadata(entry.path()).is_ok_and(|meta| meta.is_file() && meta.len() > 0)
        })
    })
}

/// A file with every byte value, and the ones a text transfer would change: CR LF pairs, lone CRs and LFs, NULs.
pub(super) fn binary() -> Vec<u8> {
    let mut bytes = b"one\r\ntwo\nthree\rfour\0\0\r\r\n\n".repeat(50);

    bytes.extend((0..=255).collect::<Vec<u8>>());
    bytes.extend(pattern(40_000));
    bytes.extend(b"\r\n");

    bytes
}

/// What the job says of a file or folder that was put on the server but whose permissions or time the server did not take.
pub(super) const NOT_KEPT: &str = "It was copied, but the server did not take its permissions or time";

/// What it says of a folder: the same, and why.
pub(super) const FOLDER_NOT_KEPT: &str = "The folder was copied, but the server did not take its permissions or time";

/// Waits (what a writer that is dropped or cancelled does is done in the background) until `dir` holds exactly `expected`
/// (as [`tree`] lists it), and says what it held if it never does.
pub(super) fn settled(dir: &Path, expected: &[&str]) {
    let mut found = tree(dir);
    let started = std::time::Instant::now();

    while found != expected && started.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(10));
        found = tree(dir);
    }

    assert_eq!(found, expected, "what the server holds");
}

/// Checks that a job that copied to a server that cannot set the time of a file said so of each of `told` (paths relative to
/// the folder of the job), and of nothing else.
pub(super) fn assert_only_not_kept(ended: &Ended, told: &[&str]) {
    let mut failed = ended.failed();

    failed.sort_unstable();

    assert_eq!(ended.outcome, Outcome::Done);
    assert_eq!(ended.skipped, 0);
    assert_eq!(failed, told, "{:?}", ended.errors);
    assert!(
        ended
            .errors
            .iter()
            .all(|item| item.error.message == NOT_KEPT || item.error.message.starts_with(FOLDER_NOT_KEPT)),
        "{:?}",
        ended.errors
    );
}
