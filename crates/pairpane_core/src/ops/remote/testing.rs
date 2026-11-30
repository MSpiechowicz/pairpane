//! A server kept in a folder of the disk, for the tests of a download. It answers like a real one (whole seconds for
//! times, links as links), and a test makes it misbehave with [`Fake::switch`]: short reads, a read that hangs, a file
//! that grows or loses its time, a call that fails.

use std::collections::VecDeque;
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
mod writer;

/// What a move says of an item it kept because its folder is not where the walk went.
#[cfg(unix)]
pub(super) const FOLDER_CHANGED: &str = "Kept the original: the folder on the server changed while it was moved";

/// What a move says of a removal whose folder turned out not to be where the removal was asked.
#[cfg(unix)]
pub(super) const REMOVED_ELSEWHERE: &str =
    "the folder on the server changed during the removal; something in another folder may have been removed";

/// What a move says of a folder whose contents it could not list after the copy, because it is a link by then.
#[cfg(unix)]
pub(super) const NOT_LISTED: &str = "The folder was copied, but what is left in it could not be listed, so it stays on the server: it changed while it was being copied";

/// When a file that a reader serves grows.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Grow {
    #[default]
    Never,
    /// Once the reader has served all it had (the read that says "the end" still does).
    AtEnd,
    /// When the reader is dropped.
    OnClose,
}

/// How the server misbehaves; nothing by default.
#[derive(Default)]
pub(super) struct Switches {
    /// The most bytes one read returns.
    pub(super) short_reads: Option<usize>,
    /// Every read waits for a cancel.
    pub(super) hang_reads: bool,
    /// A reader fails (with `fail_kind`) once it served this many bytes.
    pub(super) fail_after: Option<u64>,
    pub(super) fail_kind: Option<io::ErrorKind>,
    pub(super) grow: Grow,
    /// No file has a time.
    pub(super) no_mtime: bool,
    pub(super) fail_remove: bool,
    /// A removal finds nothing there: the item was removed by someone else in the meantime.
    pub(super) remove_finds_nothing: bool,
    pub(super) panic_reads: bool,
    /// What the server says of the size of a file differs by this much from what it sends.
    pub(super) size_skew: i64,
    /// The failures of the next opens, one each (`None`: that open works).
    pub(super) open_errors: VecDeque<Option<io::ErrorKind>>,
    /// Items a listing holds besides the ones in the folder.
    pub(super) extra_entries: Vec<(String, RemoteKind)>,
    /// The server cannot say where a folder is (no `realpath`), or where a link points (no `read_link`).
    pub(super) no_realpath: bool,
    pub(super) no_read_link: bool,
    /// Every listing from the n-th on fails (the first is number 1).
    pub(super) fail_listings_from: Option<usize>,
    /// Run once, when the n-th listing is asked for (the first is number 1), before the listing looks at a cancel.
    pub(super) at_listing: Option<(usize, Arc<dyn Fn() + Send + Sync>)>,
    /// Run once, right after the server removed a file.
    pub(super) after_remove: Option<Arc<dyn Fn() + Send + Sync>>,
    /// A listing shows files as items of a kind that is neither a file nor a folder.
    pub(super) files_as_other: bool,
    /// Run once, by the first read of a file.
    pub(super) at_first_read: Option<Arc<dyn Fn() + Send + Sync>>,
    /// The server only cleans a path when asked where it is (as some do), and follows no link.
    pub(super) lexical_realpath: bool,
    /// Run once, right after the server said where the folder named here is.
    pub(super) after_realpath: Option<(String, Arc<dyn Fn() + Send + Sync>)>,
    /// The failures of the next files made, one each (`None`: that one works).
    pub(super) create_errors: VecDeque<Option<io::ErrorKind>>,
    /// A writer fails (with `fail_kind`) once it took this many bytes.
    pub(super) fail_writes_after: Option<u64>,
    /// Every write waits for a cancel.
    pub(super) hang_writes: bool,
    pub(super) panic_writes: bool,
    /// Run once, by the first write of a file.
    pub(super) at_first_write: Option<Arc<dyn Fn() + Send + Sync>>,
    /// The server keeps the first byte of each file changed.
    pub(super) corrupt_writes: bool,
    /// Finishing a file fails with this kind (the file is not whole); not the probe an upload lays first.
    pub(super) fail_finish: Option<io::ErrorKind>,
    /// The server takes neither the mode nor the time of a file.
    pub(super) refuse_setstat: bool,
    /// The server takes no mode or time of a folder.
    pub(super) refuse_folder_meta: bool,
    /// The server cannot flush a file to its disk.
    pub(super) no_fsync: bool,
    /// A rename replaces what is at its target (a server that does).
    pub(super) replacing_rename: bool,
    /// The failures of the next renames, one each (`None`: that one works).
    pub(super) rename_errors: VecDeque<Option<io::ErrorKind>>,
    /// Run once, right before the n-th rename takes effect (the first is number 1).
    pub(super) at_rename: Option<(usize, Arc<dyn Fn() + Send + Sync>)>,
    /// Run once, right after a rename took effect.
    pub(super) after_rename: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Making a folder fails with this kind.
    pub(super) fail_make_dir: Option<io::ErrorKind>,
    /// The server does not tell `A.txt` from `a.txt` (it keeps every name in lower case), `\u{e9}` from `e` and an accent
    /// (composed or not), or `a` from `a.` (it drops trailing dots and spaces).
    pub(super) case_insensitive: bool,
    /// The server takes `\` for a separator, as a server on Windows does, and cleans a path of `..` by its text alone,
    /// out of its own folder if the path says so.
    pub(super) backslash_separator: bool,
    /// The file made next whose name ends so is made, and the call then fails with that kind, as when the connection is
    /// lost before the answer is had (the file is left, with no writer for it).
    pub(super) lose_creation: Option<(&'static str, io::ErrorKind)>,
    /// A file that is discarded is removed a moment after the call returns (see `RemoteFs::discard_file`).
    pub(super) slow_discard: bool,
    /// Every look at one path (`lstat`) from the n-th on fails (the first is number 1).
    pub(super) fail_lstats_from: Option<usize>,
}

#[derive(Default)]
struct Shared {
    switches: Mutex<Switches>,
    handles: AtomicUsize,
    writers: AtomicUsize,
    renames: AtomicUsize,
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

    fn refuse_removal(&self) -> io::Result<()> {
        let switches = self.shared.switches();

        if switches.fail_remove {
            return Err(io::Error::other("the server refused to remove it"));
        }
        if switches.remove_finds_nothing {
            return Err(io::ErrorKind::NotFound.into());
        }

        Ok(())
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
        mode: mode_of(meta),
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
