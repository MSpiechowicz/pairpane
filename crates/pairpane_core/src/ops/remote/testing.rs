//! A server kept in a folder of the disk, for the tests of a download. It answers like a real one (whole seconds for
//! times, links as links), and a test makes it misbehave with [`Fake::switch`]: short reads, a read that hangs, a file
//! that grows or loses its time, a call that fails.

use std::fs::{self, Metadata};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::UNIX_EPOCH;

use tempfile::TempDir;
use unicode_normalization::UnicodeNormalization;

use crate::model::{Answer, ConflictInfo, OpKind, Outcome};
use crate::vfs::{RemoteKind, RemoteMeta, RemotePath};

use super::super::Request;
use super::super::testing::{Ended, Rig, put, temp};

mod reader;
mod serve;
mod switches;
mod writer;

pub(super) use switches::{Grow, Switches};

/// What a move says of an item it kept because its folder is not where the walk went.
#[cfg(unix)]
pub(super) const FOLDER_CHANGED: &str = "Kept the original: the folder on the server changed while it was moved";

/// What a move says of a removal whose folder turned out not to be where the removal was asked.
#[cfg(unix)]
pub(super) const REMOVED_ELSEWHERE: &str =
    "the folder on the server changed during the removal; something in another folder may have been removed";

/// What a move says as a whole when it ends because a folder of the server was seen to be swapped.
#[cfg(unix)]
pub(super) const MOVE_STOPPED: &str =
    "Stopped: the folder on the server changed during the move; nothing more was removed from the server";

#[derive(Default)]
struct Shared {
    switches: Mutex<Switches>,
    handles: AtomicUsize,
    writers: AtomicUsize,
    renames: AtomicUsize,
    removes: AtomicUsize,
    rmdirs: AtomicUsize,
    mkdirs: AtomicUsize,
    syncs: AtomicUsize,
    lstats: AtomicUsize,
    biggest_read: AtomicUsize,
    listings: AtomicUsize,
    looks: AtomicUsize,
}

impl Shared {
    fn switches(&self) -> MutexGuard<'_, Switches> {
        self.switches.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The server: the folder `root` is its `/`.
pub(super) struct Fake {
    root: PathBuf,
    _own: Option<TempDir>,
    shared: Arc<Shared>,
}

impl Fake {
    /// A server of its own, empty.
    pub(super) fn new() -> Arc<Self> {
        let own = TempDir::new().expect("temp dir");

        Arc::new(Self {
            root: own.path().to_owned(),
            _own: Some(own),
            shared: Arc::default(),
        })
    }

    /// A server whose `/` is the existing folder `root`: it holds what is there, as a server on this very computer does.
    pub(super) fn over(root: &Path) -> Arc<Self> {
        Arc::new(Self {
            root: root.to_owned(),
            _own: None,
            shared: Arc::default(),
        })
    }

    /// The file or folder `rel` of the server, on this computer's disk.
    pub(super) fn at(&self, rel: &str) -> PathBuf {
        self.root.join(rel)
    }

    /// Puts the file `rel` on the server.
    pub(super) fn put(&self, rel: &str, bytes: &[u8]) {
        let path = self.at(rel);

        fs::create_dir_all(path.parent().expect("a parent")).expect("folders");
        fs::write(path, bytes).expect("file");
    }

    pub(super) fn switch(&self, set: impl FnOnce(&mut Switches)) {
        set(&mut self.shared.switches());
    }

    /// What `look` makes of the switches, for a test that has to see what a call left in them.
    pub(super) fn switch_len(&self, look: impl FnOnce(&Switches) -> usize) -> usize {
        look(&self.shared.switches())
    }

    /// Files open for reading now.
    pub(super) fn handles(&self) -> usize {
        self.shared.handles.load(Ordering::SeqCst)
    }

    /// Files open for writing now.
    pub(super) fn writers(&self) -> usize {
        self.shared.writers.load(Ordering::SeqCst)
    }

    /// Renames asked of the server.
    pub(super) fn renames(&self) -> usize {
        self.shared.renames.load(Ordering::SeqCst)
    }

    /// Files the server was asked to remove (a removal that is refused counts).
    pub(super) fn removes(&self) -> usize {
        self.shared.removes.load(Ordering::SeqCst)
    }

    /// Folders the server was asked to remove (a removal that is refused counts).
    pub(super) fn rmdirs(&self) -> usize {
        self.shared.rmdirs.load(Ordering::SeqCst)
    }

    /// Folders the server was asked to make (a call that is refused counts).
    pub(super) fn mkdirs(&self) -> usize {
        self.shared.mkdirs.load(Ordering::SeqCst)
    }

    /// Files the server flushed to its disk.
    pub(super) fn syncs(&self) -> usize {
        self.shared.syncs.load(Ordering::SeqCst)
    }

    /// Calls a caller waited for, one after the other: a batch of looks at once counts as one.
    pub(super) fn round_trips(&self) -> usize {
        self.shared.looks.load(Ordering::SeqCst)
    }

    /// The most bytes a read was asked for.
    pub(super) fn biggest_read(&self) -> usize {
        self.shared.biggest_read.load(Ordering::SeqCst)
    }

    /// Counts a removal asked of the server (of a `folder` or of a file), runs the hook that waits for it, and fails it when
    /// a test asks for that.
    fn begin_removal(&self, folder: bool) -> io::Result<()> {
        let counter = if folder {
            &self.shared.rmdirs
        } else {
            &self.shared.removes
        };
        counter.fetch_add(1, Ordering::SeqCst);
        let number = self.removals();

        let before = {
            let mut switches = self.shared.switches();

            match &switches.at_remove {
                Some((wanted, _)) if *wanted == number => switches.at_remove.take(),
                _ => None,
            }
        };

        if let Some((_, hook)) = before {
            hook();
        }

        let switches = &mut *self.shared.switches();

        if let Some(kind) = switches.remove_errors.pop_front().flatten() {
            return Err(kind.into());
        }
        if switches.fail_remove || (folder && switches.fail_remove_dir) {
            return Err(io::Error::other("the server refused to remove it"));
        }
        if switches.remove_finds_nothing {
            return Err(io::ErrorKind::NotFound.into());
        }

        Ok(())
    }

    /// Removals asked so far, of files and of folders.
    fn removals(&self) -> usize {
        self.removes() + self.rmdirs()
    }

    /// What the server says of `path` itself, not counted as a call.
    fn look(&self, path: &RemotePath) -> io::Result<Option<RemoteMeta>> {
        self.seen(fs::symlink_metadata(self.on_disk(path)))
    }

    fn on_disk(&self, path: &RemotePath) -> PathBuf {
        // In one piece: a path of a thousand names is not built name by name for each of a million looks.
        let below = path.as_str().trim_start_matches('/');
        let (folding, backslashes) = {
            let switches = self.shared.switches();

            (switches.case_insensitive, switches.backslash_separator)
        };

        if backslashes {
            lexical(&self.root, below)
        } else if folding {
            self.root.join(folded(below))
        } else {
            self.root.join(below)
        }
    }

    fn describe(&self, meta: &Metadata) -> RemoteMeta {
        describe(meta, &self.shared.switches())
    }

    /// What the server answers for an item that was looked at (`None` when it is not there).
    fn seen(&self, looked: io::Result<Metadata>) -> io::Result<Option<RemoteMeta>> {
        match looked {
            Ok(meta) => Ok(Some(self.describe(&meta))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }
}

/// `below` as a server that keeps names folded spells them on its disk (see `Switches::case_insensitive`).
fn folded(below: &str) -> String {
    let names: Vec<String> = below
        .split('/')
        .map(|name| {
            name.trim_end_matches(['.', ' '])
                .nfc()
                .collect::<String>()
                .to_lowercase()
        })
        .collect();

    names.join("/")
}

/// Where `below` leads from `root` for a server that takes `\` for a separator and cleans `..` without looking at the disk.
fn lexical(root: &Path, below: &str) -> PathBuf {
    let mut path = root.to_owned();

    for name in below.split(['/', '\\']) {
        match name {
            "" | "." => {}
            ".." => {
                path.pop();
            }
            other => path.push(other),
        }
    }

    path
}

fn describe(meta: &Metadata, switches: &Switches) -> RemoteMeta {
    let kind = if meta.is_symlink() {
        RemoteKind::Link
    } else if meta.is_dir() {
        RemoteKind::Dir
    } else if meta.is_file() {
        RemoteKind::File
    } else {
        RemoteKind::Other
    };
    let size = if kind == RemoteKind::File {
        u64::try_from(i64::try_from(meta.len()).expect("small") + switches.size_skew).unwrap_or(0)
    } else {
        0
    };
    let seconds = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok());

    RemoteMeta {
        kind,
        size,
        modified_ms: seconds
            .filter(|_| !switches.no_mtime)
            .map(|time| i64::try_from(time.as_secs()).expect("a time") * 1000),
        mode: mode_of(meta).filter(|_| !switches.no_mode),
    }
}

#[cfg(unix)]
fn mode_of(meta: &Metadata) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;

    Some(meta.permissions().mode() & 0o777)
}

#[cfg(not(unix))]
fn mode_of(_: &Metadata) -> Option<u32> {
    None
}

/// A download of `names` from the server folder `dir` into `to`.
pub(super) fn download(kind: OpKind, server: &Arc<Fake>, dir: &str, names: &[&str], to: &Path) -> Request {
    Request::download(
        kind,
        Arc::<Fake>::clone(server),
        RemotePath::new(dir).expect("path"),
        names.iter().map(|name| (*name).to_owned()).collect(),
        to.to_owned(),
        false,
    )
}

/// Downloads `names` from the root of the server into `to` and waits for the end of the job.
pub(super) fn fetch(rig: &mut Rig, kind: OpKind, server: &Arc<Fake>, names: &[&str], to: &Path) -> Ended {
    rig.run(download(kind, server, "/", names, to))
}

/// An upload of `names` of the folder `from` into the folder `dir` of the server.
pub(super) fn upload(kind: OpKind, server: &Arc<Fake>, dir: &str, from: &Path, names: &[&str]) -> Request {
    Request::upload(
        kind,
        from.to_owned(),
        names.iter().map(|name| (*name).to_owned()).collect(),
        Arc::<Fake>::clone(server),
        RemotePath::new(dir).expect("path"),
        false,
    )
}

/// A deletion of `names` of the server folder `dir`.
pub(super) fn remove(server: &Arc<Fake>, dir: &str, names: &[&str]) -> Request {
    Request::remote_delete(
        Arc::<Fake>::clone(server),
        RemotePath::new(dir).expect("path"),
        names.iter().map(|name| (*name).to_owned()).collect(),
    )
}

/// Uploads `names` of the folder `from` to the root of the server and waits for the end of the job.
pub(super) fn send(rig: &mut Rig, kind: OpKind, server: &Arc<Fake>, from: &Path, names: &[&str]) -> Ended {
    rig.run(upload(kind, server, "/", from, names))
}

/// A server and a folder of this computer that both hold `a.txt`: "old" on the server, "new" here.
pub(super) fn both_have_a() -> (Arc<Fake>, TempDir) {
    let server = Fake::new();
    server.put("a.txt", b"old");
    let local = temp();
    put(local.path(), "a.txt", b"new");

    (server, local)
}

/// What the items of a job that failed say, in order.
pub(super) fn said(ended: &Ended) -> Vec<String> {
    ended.errors.iter().map(|item| item.error.message.clone()).collect()
}

/// The message a job that failed as a whole gives.
pub(super) fn failure(ended: &Ended) -> String {
    match &ended.outcome {
        Outcome::Failed { error } => error.message.clone(),
        other => panic!("the job did not fail: {other:?}"),
    }
}

/// Asserts that the job `ended` failed as a whole with `text`, and that the items it reported say `items`, in order.
pub(super) fn assert_stopped(ended: &Ended, text: &str, items: &[&str]) {
    assert_eq!(failure(ended), text);
    assert_eq!(said(ended), items);
}

/// Runs `request`, which asks one question, and answers it with `answer`. Returns the question and how the job ended.
pub(super) fn answered(rig: &mut Rig, request: Request, answer: Answer) -> (ConflictInfo, Ended) {
    let job = rig.start(request);
    let question = rig.answer_next(job, answer, false);

    (question, rig.wait_ended(job))
}

/// Makes the first read of a file from the server put `content` at `target` on this computer, as another program may.
pub(super) fn claim_meanwhile(server: &Fake, target: &Path, content: &'static [u8]) {
    let target = target.to_owned();

    server.switch(|switches| {
        switches.at_first_read = Some(Arc::new(move || fs::write(&target, content).expect("file")));
    });
}
