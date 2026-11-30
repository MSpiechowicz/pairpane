//! What a caller hands to the engine: the [`Request`] of a job, the [`Task`] it carries, and why a request or an answer
//! was not accepted.

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use crate::archive::Password;
use crate::model::{
    AttributeChange, HashAlgorithm, IpcError, IpcErrorCode, OpKind, PackFormat, PackLevel, PaneId, SyncDirection,
    SyncFacts,
};
use crate::vfs::{RemoteFs, RemotePath};

use super::{ArchiveJob, RenameLog, SyncLog};

/// What a job does. [`Task::Transfer`] is the copy or move that [`Request::kind`] names; every other task has
/// its own [`OpKind`] (see [`Task::kind`]).
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(
    clippy::large_enum_variant,
    reason = "one task per queued job; boxing the synchronization (larger on Windows) would buy nothing"
)]
pub enum Task {
    /// A copy or a move.
    Transfer,
    /// Writes the checksum file `output` (a plain file name) into `from`, for all the items.
    Checksum { algorithm: HashAlgorithm, output: String },
    /// Checks the files that the checksum file (the one item) lists, relative to the folder it is in.
    VerifyChecksum,
    /// Cuts the file (the one item) into parts of `part_size` bytes ([`super::MIN_PART_SIZE`] or more) in `to`.
    Split { part_size: u64 },
    /// Joins the parts of the file whose first part (`.001`) is the one item, into `to`.
    Combine,
    /// Changes permissions and times of the items in place.
    Attributes(AttributeChange),
    /// Extracts entries of the archive (the one item, a file of `from`) into `to`: the `entries` (plain names; none means
    /// everything) of the archive's folder `inner` (`""` is its root, `a/b` a folder), folders with all that is below.
    Extract {
        inner: String,
        entries: Vec<String>,
        source: ArchiveJob,
    },
    /// Packs the items of `from` into the new archive `name` (a plain file name) in `to`. The one task whose items may be
    /// paths below `from` (`a/b.txt`, see [`super::is_item_path`]; none inside another): each is stored under that
    /// path, and the folders on the way are not entries of their own unless they are items.
    Pack { name: String, options: PackJob },
    /// Adds the items of `from` to the archive (the one item, a file of `to`) under its folder `inner` (`""` is its
    /// root, `a/b` a folder), by writing a new archive and replacing the old one when it is complete. `source` is
    /// what the caller knows of the archive (its index, its state and its password).
    AddToArchive {
        name: String,
        inner: String,
        source: ArchiveJob,
    },
    /// Renames the items (in `from`; `to` is `from` too) to `targets`, plain names in the order of the items. A swap, a
    /// cycle or a chain of names works (see `batch_rename`) and nothing is ever replaced. `undo` is a job that puts an
    /// earlier one back: an item that is gone, or whose old name is taken now, is skipped and counted, not an error.
    /// `log` receives the pairs that were renamed.
    Rename {
        targets: Vec<String>,
        undo: bool,
        log: RenameLog,
    },
    /// Copies the items between two folders that are compared, each the way its [`SyncPlan`] says, then removes the items
    /// of `removals` (a mirror). The names are paths below the two roots (see [`super::is_item_path`], none inside
    /// another): first one for each plan, in order, then one for each removal. An item that is not as the scan saw it is
    /// skipped, and a removal from a folder goes to the Trash unless `permanent`.
    ///
    /// Where the folders are: for two folders `from` is the left and `to` the right one. When one side is an archive, `from`
    /// is the folder that holds the archive file and `to` the other folder. An archive of a format that is written takes
    /// copies and removals too, all in one rewrite of it (see `sync_into`).
    Sync {
        left: SyncRoot,
        right: SyncRoot,
        plans: Vec<SyncPlan>,
        removals: Vec<SyncRemove>,
        permanent: bool,
        /// Receives what the job did to its folders, for its undo (see `sync_log`).
        log: SyncLog,
    },
    /// Puts back what the synchronization `log` describes (see `sync_undo`). The names are the paths it looks at, as
    /// [`SyncLog::names`] gives them; `from` and `to` are a folder the synchronization wrote to.
    SyncUndo { log: SyncLog },
    /// A copy or a move between a server and a folder on this computer, the kind [`Request::kind`] names, or a deletion on
    /// a server ([`OpKind::Delete`]; see [`RemoteJob`]).
    Remote(RemoteJob),
}

/// Which way the items of a [`Task::Remote`] go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// From the server's folder to the request's `to` on this computer.
    Download,
    /// From the request's `from` on this computer to the server's folder.
    Upload,
    /// Nothing moves: the items of the server's folder are removed from it for good ([`OpKind::Delete`]). The request's
    /// `from` and `to` are empty.
    Remove,
}

/// The server side of a copy or a move between a server and this computer, or of a deletion on a server. The request's own
/// folder on the server's side (`from` for a download, `to` for an upload; both for a removal) holds no path: that folder is
/// `dir`, on the server `fs` talks to, and `names` are plain names inside the source folder (the folder the items are
/// removed from, for a removal).
///
/// Equal when the direction and the folder are, and the server is the same one (by identity). `Debug` says the site, the
/// folder and the direction.
#[derive(Clone)]
pub struct RemoteJob {
    pub direction: Direction,
    pub fs: Arc<dyn RemoteFs>,
    pub dir: RemotePath,
}

impl PartialEq for RemoteJob {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.fs, &other.fs) && self.direction == other.direction && self.dir == other.dir
    }
}

impl Eq for RemoteJob {}

impl fmt::Debug for RemoteJob {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.debug_struct("RemoteJob")
            .field("direction", &self.direction)
            .field("site", &self.fs.site())
            .field("dir", &self.dir)
            .finish()
    }
}

/// One side of a synchronization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncRoot {
    /// A folder on disk (see [`Task::Sync`] for which one).
    Folder,
    /// The folder `inner` (`""` is the root, `a/b` a folder) of the archive `name`, a file of the request's `from`.
    Archive {
        name: String,
        inner: String,
        source: ArchiveJob,
    },
}

/// What one item of a synchronization does, and what the scan saw of its two sides (the item is copied only while both are
/// still so).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncPlan {
    pub direction: SyncDirection,
    pub source: SyncFacts,
    pub target: Option<SyncFacts>,
}

/// One removal of a synchronization: the item only `side` has, as the scan saw it. It is removed only while it still is
/// (for a folder: the same files and bytes in its whole subtree too).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncRemove {
    pub side: PaneId,
    pub seen: SyncFacts,
    /// For a folder: the files in its subtree; 0 for a file.
    pub files: u64,
    /// For a folder: the bytes of those files; 0 for a file.
    pub bytes: u64,
    /// When the scan began, in milliseconds since the Unix epoch: nothing in a folder that is removed may be newer.
    pub scanned: i64,
}

/// How a pack job writes its archive. The format is the one the archive's `name` must have the extension of.
///
/// Equal when the options are, and the password is the same one (by identity). `Debug` says only whether there is a
/// password.
#[derive(Clone)]
pub struct PackJob {
    pub format: PackFormat,
    pub level: PackLevel,
    /// Encrypts every entry (zip: AES-256; 7z: AES-256). A tar.zst has none.
    pub password: Option<Arc<Password>>,
    /// Encrypts the names too: a 7z with a password only.
    pub encrypt_names: bool,
}

impl PartialEq for PackJob {
    fn eq(&self, other: &Self) -> bool {
        let same_password = match (&self.password, &other.password) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };

        same_password
            && self.format == other.format
            && self.level == other.level
            && self.encrypt_names == other.encrypt_names
    }
}

impl Eq for PackJob {}

impl fmt::Debug for PackJob {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.debug_struct("PackJob")
            .field("format", &self.format)
            .field("level", &self.level)
            .field("password", &self.password.is_some())
            .field("encrypt_names", &self.encrypt_names)
            .finish()
    }
}

impl Task {
    /// The server side of a [`Task::Remote`]; `None` for every other task.
    #[must_use]
    pub fn remote(&self) -> Option<&RemoteJob> {
        match self {
            Self::Remote(job) => Some(job),
            _ => None,
        }
    }

    /// The kind of job of this task; `None` for [`Task::Transfer`] and for [`Task::Remote`] but a removal (a download or an
    /// upload), which are a copy or a move by [`Request::kind`].
    #[must_use]
    pub fn kind(&self) -> Option<OpKind> {
        match self {
            Self::Transfer => None,
            Self::Checksum { .. } => Some(OpKind::Checksum),
            Self::VerifyChecksum => Some(OpKind::VerifyChecksum),
            Self::Split { .. } => Some(OpKind::Split),
            Self::Combine => Some(OpKind::Combine),
            Self::Attributes(_) => Some(OpKind::Attributes),
            Self::Extract { .. } => Some(OpKind::Extract),
            Self::Pack { .. } => Some(OpKind::Pack),
            Self::AddToArchive { .. } => Some(OpKind::AddToArchive),
            Self::Rename { .. } => Some(OpKind::Rename),
            Self::Sync { .. } => Some(OpKind::Sync),
            Self::SyncUndo { .. } => Some(OpKind::SyncUndo),
            Self::Remote(job) if job.direction == Direction::Remove => Some(OpKind::Delete),
            Self::Remote(_) => None,
        }
    }
}

/// A job to start. Paths are what the webview sent, already checked for syntax by the caller
/// (`check_folder` for the folders, `is_plain_name` for every name, `is_item_path` for those of a pack); the engine resolves them on its worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    /// Copy or move for a [`Task::Transfer`] or a [`Task::Remote`] copy; the kind of the task otherwise (`submit` refuses a
    /// mismatch): [`OpKind::Delete`] for a removal on a server.
    pub kind: OpKind,
    /// The folder the items are in.
    pub from: PathBuf,
    /// The items, as plain names inside `from` (for a [`Task::Pack`] also relative paths below it). At least 1 and at most
    /// [`super::MAX_NAMES`], without duplicates; exactly 1 for a verify, a split and a combine.
    pub names: Vec<String>,
    /// The folder to put the items into; created when missing. For a task that works in place (checksum, verify,
    /// attributes) it is `from`.
    pub to: PathBuf,
    /// Re-read and hash each copied file before committing it.
    pub verify: bool,
    pub task: Task,
}

impl Request {
    /// A request for `task`, with the kind the task has, no verification and `to` as the target folder. A
    /// [`Task::Transfer`] is made a copy; set `kind` to [`OpKind::Move`] for a move.
    #[must_use]
    pub fn task(from: PathBuf, names: Vec<String>, to: PathBuf, task: Task) -> Self {
        Self {
            kind: task.kind().unwrap_or(OpKind::Copy),
            from,
            names,
            to,
            verify: false,
            task,
        }
    }

    /// A download of the `names` of the server folder `from` into the folder `to` of this computer: a copy, or a move
    /// (`kind`: [`OpKind::Copy`] or [`OpKind::Move`], which `submit` checks) that removes each item from the server once
    /// it is in place. The request's own `from` is empty.
    #[must_use]
    pub fn download(
        kind: OpKind,
        fs: Arc<dyn RemoteFs>,
        from: RemotePath,
        names: Vec<String>,
        to: PathBuf,
        verify: bool,
    ) -> Self {
        Self {
            kind,
            from: PathBuf::new(),
            names,
            to,
            verify,
            task: Task::Remote(RemoteJob {
                direction: Direction::Download,
                fs,
                dir: from,
            }),
        }
    }

    /// An upload of the `names` of the folder `from` of this computer into the folder `to` of the server `fs` talks to:
    /// a copy, or a move (`kind`: [`OpKind::Copy`] or [`OpKind::Move`], which `submit` checks) that removes each item
    /// from this computer once it is in place on the server. The request's own `to` is empty.
    #[must_use]
    pub fn upload(
        kind: OpKind,
        from: PathBuf,
        names: Vec<String>,
        fs: Arc<dyn RemoteFs>,
        to: RemotePath,
        verify: bool,
    ) -> Self {
        Self {
            kind,
            from,
            names,
            to: PathBuf::new(),
            verify,
            task: Task::Remote(RemoteJob {
                direction: Direction::Upload,
                fs,
                dir: to,
            }),
        }
    }

    /// A deletion of the `names` of the folder `dir` of the server `fs` talks to, for good: files and links go as they
    /// are, folders with all that is in them, and nothing a link leads to is touched. The request's `from` and `to` are
    /// empty, and the job's kind is [`OpKind::Delete`].
    #[must_use]
    pub fn remote_delete(fs: Arc<dyn RemoteFs>, dir: RemotePath, names: Vec<String>) -> Self {
        Self {
            kind: OpKind::Delete,
            from: PathBuf::new(),
            names,
            to: PathBuf::new(),
            verify: false,
            task: Task::Remote(RemoteJob {
                direction: Direction::Remove,
                fs,
                dir,
            }),
        }
    }
}

/// Why `submit` did not accept a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// [`super::MAX_JOBS`] jobs exist already; trying again later may work.
    Busy,
    /// The request has no names, more than [`super::MAX_NAMES`], a name twice, or a name that is not a plain file name (for
    /// a pack: nor a relative path of plain names, or one inside another).
    InvalidNames,
    /// A name is longer than [`super::MAX_NAME_UNITS`], or the names together take more than [`super::MAX_NAMES_BYTES`].
    NamesTooLarge,
    /// The kind and the task do not belong together, a verify, split or combine has other than one name, a part is
    /// shorter than [`super::MIN_PART_SIZE`], or an attribute change is empty, out of range or not for this system.
    InvalidTask,
}

/// A job that is not known: it never existed, or it has ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnknownJob;

/// Why `answer` was not accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnswerError {
    /// The job is not known (see [`UnknownJob`]).
    UnknownJob,
    /// The job has no open question with that number: it was answered already, or the number is made up.
    StaleQuestion,
}

impl From<Refused> for IpcError {
    fn from(refused: Refused) -> Self {
        match refused {
            Refused::Busy => Self::new(IpcErrorCode::Busy, "too many transfers are running; try again shortly"),
            Refused::InvalidNames => Self::new(
                IpcErrorCode::InvalidInput,
                "choose between 1 and 100000 different items",
            ),
            Refused::NamesTooLarge => Self::new(
                IpcErrorCode::InvalidInput,
                "an item name, or the names together, are too long",
            ),
            Refused::InvalidTask => Self::new(IpcErrorCode::InvalidInput, "this job cannot start with these items"),
        }
    }
}

impl From<UnknownJob> for IpcError {
    fn from(_: UnknownJob) -> Self {
        Self::new(IpcErrorCode::NotFound, "that transfer is not running")
    }
}

impl From<AnswerError> for IpcError {
    fn from(error: AnswerError) -> Self {
        match error {
            AnswerError::UnknownJob => UnknownJob.into(),
            AnswerError::StaleQuestion => Self::new(IpcErrorCode::InvalidInput, "that question is no longer open"),
        }
    }
}
