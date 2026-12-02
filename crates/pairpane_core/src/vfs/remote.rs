//! The contract between a pane's listing and a server it browses: [`RemotePath`], what a server says about a path
//! ([`RemoteMeta`], [`RemoteEntry`]) and the [`RemoteFs`] that asks it.
//!
//! The core knows no protocol: the crate that speaks to a server implements [`RemoteFs`], and the folder that lists
//! one (`RemoteFolder`) works through the trait alone. Paths are the server's, in POSIX form, and never
//! touch the local file system. What a copy to a server writes is a [`RemoteWriter`] (see `remote_write`).

use std::fmt;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::model::SiteId;
use crate::ops::MOVE_NEEDS_EXACT;

use super::remote_write::RemoteWriter;

/// The longest path accepted, in bytes (what Linux allows).
pub const MAX_REMOTE_PATH: usize = 4096;

/// An absolute path on a server: `/` or `/a/b`. Components are plain names: never empty, `.`, `..`, or holding a NUL;
/// there is no trailing slash. A path is checked when made, so every `RemotePath` can be sent to a server as it is.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RemotePath(String);

impl RemotePath {
    /// The root, `/`.
    pub fn root() -> Self {
        Self("/".to_owned())
    }

    /// `text` as a path. `InvalidInput` (the error holds no path) when it is not absolute, has an empty, `.` or `..`
    /// component or a NUL, ends in `/` (other than the root itself) or is longer than [`MAX_REMOTE_PATH`].
    pub fn new(text: &str) -> io::Result<Self> {
        if text.len() > MAX_REMOTE_PATH {
            return Err(invalid("the path is too long"));
        }

        let Some(below_root) = text.strip_prefix('/') else {
            return Err(invalid("the path is not absolute"));
        };

        if !below_root.is_empty() {
            for name in below_root.split('/') {
                check_name(name)?;
            }
        }

        Ok(Self(text.to_owned()))
    }

    /// The path as text, for the wire and the screen.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// This is the root.
    pub fn is_root(&self) -> bool {
        self.0 == "/"
    }

    /// The path of `name` inside this folder. `name` must be one plain name: not empty, `.` or `..`, no `/`, no NUL;
    /// the result must stay within [`MAX_REMOTE_PATH`]. `InvalidInput` otherwise.
    pub fn join(&self, name: &str) -> io::Result<Self> {
        check_name(name)?;

        let mut joined = String::with_capacity(self.0.len() + 1 + name.len());
        joined.push_str(&self.0);

        if !self.is_root() {
            joined.push('/');
        }

        joined.push_str(name);

        if joined.len() > MAX_REMOTE_PATH {
            return Err(invalid("the path is too long"));
        }

        Ok(Self(joined))
    }

    /// The folder above; `None` for the root.
    pub fn parent(&self) -> Option<Self> {
        if self.is_root() {
            return None;
        }

        let cut = self.0.rfind('/').unwrap_or(0);

        Some(Self(if cut == 0 {
            "/".to_owned()
        } else {
            self.0[..cut].to_owned()
        }))
    }

    /// The names from the root down; none for the root.
    pub fn components(&self) -> impl Iterator<Item = &str> {
        self.0.split('/').filter(|name| !name.is_empty())
    }
}

impl fmt::Display for RemotePath {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(&self.0)
    }
}

/// Whether `name` is one plain name a server may hold: not empty, `.` or `..`, and holding neither `/` nor NUL. A server
/// that is faulty or hostile can send anything else; a caller that shows or uses a name from one checks it with this.
pub fn is_remote_name(name: &str) -> bool {
    check_name(name).is_ok()
}

/// A fixed message without the path that failed; the error is shown to the user and logged.
fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

/// One component: not empty, `.` or `..`, and holding neither `/` nor NUL.
fn check_name(name: &str) -> io::Result<()> {
    if name.is_empty() || name == "." || name == ".." {
        return Err(invalid("the path has an empty, '.' or '..' name"));
    }

    if name.contains(['/', '\0']) {
        return Err(invalid("the path has a name with '/' or NUL"));
    }

    Ok(())
}

/// What an item on a server is. A symbolic link is its own kind until its target is looked at (see [`RemoteFs::stat`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteKind {
    Dir,
    File,
    /// A symbolic link.
    Link,
    /// A device, socket, pipe, or anything the server does not say.
    Other,
}

/// What a server reports about one item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemoteMeta {
    pub kind: RemoteKind,
    /// Size in bytes; 0 when the server does not say, and for folders.
    pub size: u64,
    /// Last modification, in milliseconds since the Unix epoch; `None` when the server does not say.
    pub modified_ms: Option<i64>,
    /// Unix permission bits (`0o644`, without the file type); `None` when the server does not say.
    pub mode: Option<u32>,
}

/// One item of a remote folder, with the attributes the listing returned for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteEntry {
    /// The name inside the folder. It comes from the server: a caller must not trust it to be a plain name.
    pub name: String,
    pub meta: RemoteMeta,
}

/// A connected server, as far as browsing, downloading, uploading, deleting and renaming go. The implementation is
/// blocking and may be called from several threads at once; every call ends (with `TimedOut` at the latest) even when
/// the server stops answering.
///
/// Errors are `io::Error`s with a fixed message and no path, host, user or secret in it, whatever the cause: the
/// caller shows them as they are, and they are logged. The kind says what happened (`NotFound`, `AlreadyExists`,
/// `PermissionDenied`, `TimedOut`, `ConnectionAborted` for a lost connection, `Unsupported`, `Other`).
///
/// A call that reads (`read_dir`, `stat`, `lstat`, `read_link`, `open_read`) may be repeated on a new connection when
/// the old one was lost. A call that changes the server (`remove_file`, `remove_dir`, `create_new`, `rename`,
/// `make_dir`, `set_folder_meta`, `discard_file`) never is: after a lost connection the caller cannot
/// tell whether it took effect, and says so. The file a [`RemoteWriter`] is writing lives on one connection: when it is
/// lost, the writer fails and the file is not continued. `read_dir`, [`RemoteReader::read`], [`RemoteWriter::write`] and
/// [`RemoteWriter::finish`] react to a cancel (`Interrupted`); every other call runs to its own limit, and a caller
/// does not set a cancel to hurry a rename or a remove.
///
/// A download that moves a file tells a change of it by its size and its time (a whole second on SFTP): a file that is
/// rewritten to the same size within the same second goes unseen, and the move then removes a newer original. SFTP has no
/// call that closes this; a caller that cannot accept it copies instead of moving.
///
/// A server cannot be made to remove an item only if it is still where it was looked at: the calls that change it name
/// a path, and a folder on that path may be swapped for a link between a check and the call. [`RemoteFs::realpath`]
/// narrows that window (a caller checks the folder right before it removes or renames), it does not close it.
/// An upload has the same window, and two more that SFTP leaves open. A deletion, a rename and a new folder have it too
/// (see `rename_on_server`, `make_server_folders` and `Request::remote_delete` of the engine), each checked right before
/// and right after the call:
///
/// - OpenSSH renames a link, a device, a socket or a fifo by looking at the new name with `stat`, which follows a link: a
///   link that leads nowhere, put at the new name between the caller's `lstat` of it and the rename, is replaced. It renames
///   a regular file with a hard link and an unlink, which never replaces, unless the link is refused (FAT or exFAT, some
///   FUSE and network mounts, `fs.protected_hardlinks` for a file of someone else): it then looks and renames, and a
///   dangling link, or anything else put at the new name in that window, is replaced. A folder can replace an empty folder,
///   but not a non-folder (`rename(2)` fails with `ENOTDIR`). The `lstat` right before is all a caller has.
/// - `rename` is meant never to replace its target (what a new file is put in place with, so that a file that
///   appeared meanwhile is not overwritten). A server that replaces on a plain rename (an old one, or one that maps
///   it to a replacing call) does overwrite it; the caller's lookup right before is all there is.
/// - A deletion removes whatever has the chosen names in the folder when the job runs, not what the user saw: one that is
///   queued behind a job that put another item at one of the names (an upload of the same name, say) removes that item.
/// - Another user who may write to the folder the upload writes into can swap the temporary file for another file or a
///   link before the rename; the rename then puts that in place. A folder shared with writers is not safe to upload to.
/// - A writer in the folder can swap the finished temporary file for another file of the same size (the upload checks
///   a file by its size) in a folder where the sticky bit does not keep others from replacing a file: a move then
///   removes the original from this computer although what the server holds is not it. Only a folder of one's own, or one
///   whose sticky bit holds, is safe to move into. The upload gives its folders `mode & 0o777`, which drops the sticky
///   bit (SFTP carries the nine permission bits only).
/// - A save from the editor (`save_on_server`) puts a new file in place of the old one by renaming, as an upload that
///   replaces does. The new file is made by the user the server runs the call as: its owner is the signed-in user and its
///   group that user's default group (not the old file's), and hard links to the old file, its ACLs and extended attributes
///   are not kept (only the permission bits are; a file whose mode the server did not say is saved as `0o600`). The window
///   between the last look at the name and the set-aside is open as in an upload: a file that is replaced by another in it
///   is set aside and removed as if it were the old one.
/// - Where there is no `lsetstat@openssh.com` ([`RemoteFs::set_folder_meta`]), setting a folder's mode and time follows
///   a link put in its place, and changes what the link leads to.
///
/// An FTP server (`pairpane_remote`) leaves more open than SFTP does, because the protocol has no call that does what
/// SFTP's do in one step:
///
/// - There is no exclusive create. [`RemoteFs::create_new`] looks at the name first (with `MLST` where the server has it,
///   else with `SIZE` and `CWD`) and then stores to it, so a file made at the name in the gap between the two is
///   overwritten. The names an upload and a save choose are random 64-bit ones, which makes that negligible; it is not
///   impossible for a name a caller chose itself.
/// - A file is made with the server's own default permissions, whatever `mode` says: `STOR` carries none. The file is
///   readable by whoever the server's defaults allow until it is finished, when the mode is set (`SITE CHMOD`, where the
///   server has it). A server that has none leaves the mode as it was made, and [`Finished::meta_set`] says so.
/// - The same window is open in [`RemoteFs::rename`] as in the first item: the target is looked at, and `RNFR` and `RNTO`
///   follow as one exchange; `RNTO` replaces a file put at the target in between (and a server that refuses to replace
///   is told apart from one that does by looking at the target again after a refusal). A caller's `lstat` right before is
///   all there is, as on SFTP.
/// - A name that a server answers `550` for to `SIZE`, `CWD` and `MLST` but accepts as the target of `RNTO` (a name it hides, or
///   one that it denies the user, as some servers do for dot files or for a folder that the user may not enter) is taken to
///   be free: a file that is there is replaced. The listing that a rename looks at on a server with no `MLST` finds the name
///   where the server lists it, which costs a listing of the folder for each rename.
/// - There is no flush to the disk: [`WriteEnd::sync`] is not done and [`Finished::synced`] is `false`. A move to an FTP
///   server removes the original once the server has told, after the transfer, the size the file has.
/// - `SITE CHMOD` and `MFMT`, which set a file's mode and time (and a folder's, [`RemoteFs::set_folder_meta`]), follow a
///   link at the path: a link put in the place of a folder between a check and the call changes what it leads to. Nothing
///   on the server can be asked to do otherwise (the residual of `set_folder_meta` above applies to every FTP server).
/// - `PWD`, which [`RemoteFs::realpath`] reads after changing into the folder, is spelled by the server: one that keeps
///   the logical path it was given (a link is not resolved) shows a folder swapped for a link as the folder it was. The
///   caller compares the path with where it expects the folder to be, and refuses to move through a link where the
///   server does not resolve them (see above).
/// - A server whose `MLST` follows links (it shows what a link leads to in place of the link) and whose `PWD` is logical
///   (`ShowSymlinks` off in ProFTPD) hides a folder swapped for a link from every check there is; a move or an upload to
///   a folder that others can change is not safe on such a server.
///
/// `lstat`, `realpath`, `open_read`, `remove_file`, `remove_dir`, `create_new`, `rename`, `make_dir`
/// and `set_folder_meta` have a default that fails with `Unsupported`, so a server that only browses implements the first
/// five methods. A caller that removes or renames things also asks `read_link` of each
/// link on the way to its folder (a server that does not resolve links in `realpath` shows a link repointed only by
/// where it leads), and refuses to move through a link where the server says `Unsupported`. A server whose `realpath`
/// does not resolve links at all is refused a move through a link: the folders its target leads through cannot be told.
pub trait RemoteFs: Send + Sync {
    /// The connection this answers for.
    fn site(&self) -> SiteId;

    /// What the path bar calls the server.
    fn label(&self) -> &str;

    /// Whether a move to or from this server is allowed: the server tells a file's exact size and time. A move removes
    /// the original only after it has seen the copy whole and the original unchanged, which compares sizes and times
    /// (see the residual above); a server that does not tell them exactly (an FTP server without `MLST`) takes copies
    /// but no move, and a job that moves is refused before anything is written or removed. An FTP server also has to be
    /// reached over FTPS: what the comparison sees over a connection that is not encrypted can be changed on the way. The
    /// default is `true`.
    fn can_move(&self) -> bool {
        true
    }

    /// The fixed words of the refusal of a move when [`can_move`](Self::can_move) is `false`: the server does not tell the
    /// exact size and time of a file ([`MOVE_NEEDS_EXACT`]), unless it says that of a connection that is not encrypted.
    fn move_refusal(&self) -> &'static str {
        MOVE_NEEDS_EXACT
    }

    /// The fixed words shown to the user when this site takes no changes yet (a device's folders, say), `None` when it takes
    /// them. A caller that is about to change something here asks first and refuses the job with these words, before
    /// anything is made or removed, instead of failing item by item. The default is `None`.
    fn refuses_changes(&self) -> Option<&'static str> {
        None
    }

    /// Whether a file made by [`create_new`](Self::create_new) with a private mode (no permission for the group or others) is
    /// private from the moment it exists, as an SFTP file that is opened with its mode is. An FTP server makes it with its
    /// own defaults, as `STOR` carries no mode, and the file is only private once the mode is set afterwards
    /// ([`Finished::meta_set`]): an upload then fails the item of a private file whose mode the server did not take (and
    /// whose `meta.mode` does not show a private one), and removes the copy. The default is `true`.
    fn creates_private(&self) -> bool {
        true
    }

    /// Whether this server is known to take the mode of a file made by [`create_new`](Self::create_new) (the mode a writer is
    /// finished with): `Some(false)` when it has said that it does not (an FTP server that does not do `SITE CHMOD`), so an
    /// upload of a private file to a server that does not make it private ([`creates_private`](Self::creates_private)) is
    /// refused before the file is made, `None` when it is not known yet. The answer holds for any file the job makes (the
    /// names it makes are always ones the mode can be given to). The default is `None`.
    fn can_set_mode(&self) -> Option<bool> {
        None
    }

    /// The entries of `dir`, in no particular order and without `.` and `..` when the server leaves them out (a caller
    /// drops them anyway). The attributes are those of the entries themselves (`lstat`): a symbolic link is
    /// [`RemoteKind::Link`], not what it points to. Stops early with an `Interrupted` error once `cancel` is set,
    /// between the pages the server sends.
    fn read_dir(&self, dir: &RemotePath, cancel: &AtomicBool) -> io::Result<Vec<RemoteEntry>>;

    /// The attributes of `path`, following symbolic links (`stat`); `None` when it does not exist, which for a link
    /// is a link that points nowhere.
    fn stat(&self, path: &RemotePath) -> io::Result<Option<RemoteMeta>>;

    /// Where the symbolic link `path` points, as written in the link.
    fn read_link(&self, path: &RemotePath) -> io::Result<String>;

    /// The attributes of `path` itself (`lstat`): a symbolic link is [`RemoteKind::Link`], not what it points to.
    /// `None` when it does not exist.
    fn lstat(&self, _path: &RemotePath) -> io::Result<Option<RemoteMeta>> {
        Err(unsupported())
    }

    /// [`RemoteFs::lstat`] of each of `paths`, one answer for each and in the same order. A server that can have several
    /// requests in flight answers them in about the time of one (a caller checks a long way of folders with it); the
    /// default asks one after the other. Once `cancel` is set, the answers not yet had are `Interrupted` errors. There is
    /// one answer for each path: a caller treats any other count as a server that cannot be trusted. A long way costs
    /// round trips in proportion to its length (SFTP keeps 64 requests in flight, so about `paths / 64`); a move of a tree
    /// `n` folders deep asks about `n * n / 64` looks in all, a bound that is accepted.
    fn lstat_many(&self, paths: &[RemotePath], cancel: &AtomicBool) -> Vec<io::Result<Option<RemoteMeta>>> {
        paths
            .iter()
            .map(|path| {
                if cancel.load(Ordering::Relaxed) {
                    Err(io::ErrorKind::Interrupted.into())
                } else {
                    self.lstat(path)
                }
            })
            .collect()
    }

    /// `path` with every symbolic link in it resolved, as the server spells it: `NotFound` when it does not exist. A
    /// caller that removes things on a server compares this with where it expects the folder to be (the path of the
    /// folder it started in, resolved once, and the plain names below it), to see a folder swapped for a link.
    fn realpath(&self, _path: &RemotePath) -> io::Result<RemotePath> {
        Err(unsupported())
    }

    /// Opens the file `path` for reading. `NotFound` when it does not exist. The reader keeps the server's
    /// resources until it is dropped.
    fn open_read(&self, _path: &RemotePath) -> io::Result<Box<dyn RemoteReader>> {
        Err(unsupported())
    }

    /// Removes the file `path` (never a folder; a link is removed as the link, what it leads to stays). Not repeated on a
    /// new connection (see above). Called by a move, an upload (a file it replaces or discards), a save from the editor
    /// (the old file it replaced, and its own temporary file) and a deletion.
    fn remove_file(&self, _path: &RemotePath) -> io::Result<()> {
        Err(unsupported())
    }

    /// Removes the folder `path` when it is empty. Not repeated on a new connection (see above). Called by a move and a
    /// deletion, after what is in the folder.
    fn remove_dir(&self, _path: &RemotePath) -> io::Result<()> {
        Err(unsupported())
    }

    /// Makes the file `path`, new and empty, for writing: it must not exist (the check and the creation are one call on
    /// the server, so a file or a link that is there is never opened or followed): `AlreadyExists` when something is
    /// there, even a link that points nowhere. `mode` is the permission bits the file is made with (`0o600` for a file
    /// that is not yet whole). Never repeated on a new connection, and a caller that gets `AlreadyExists` for a name
    /// it chose at random tries another. Called by an upload and by a save from the editor (for its temporary file).
    ///
    /// The writer holds the server's handle for the file until it is finished or dropped; dropping it unfinished closes
    /// the file and removes it, in the background (see [`RemoteWriter`]).
    fn create_new(&self, _path: &RemotePath, _mode: u32) -> io::Result<Box<dyn RemoteWriter>> {
        Err(unsupported())
    }

    /// Moves `from` to `to` without replacing: `AlreadyExists` when `to` exists (a file, a folder or a link), and
    /// `NotFound` when `from` does not. Never repeated on a new connection. A server that replaces on a rename is the
    /// residual above. Called by an upload and a save from the editor (to put a file in place, and to move one aside) and
    /// by a rename.
    fn rename(&self, _from: &RemotePath, _to: &RemotePath) -> io::Result<()> {
        Err(unsupported())
    }

    /// Makes the folder `path` with the permission bits `mode`: `AlreadyExists` when anything is there already. Never
    /// repeated on a new connection. The server's own mask may take bits from `mode`; a caller that needs more sets
    /// them with [`RemoteFs::set_folder_meta`]. Called by an upload and a new folder.
    fn make_dir(&self, _path: &RemotePath, _mode: u32) -> io::Result<()> {
        Err(unsupported())
    }

    /// Gives the folder `path` the permission bits `mode` (the lowest nine) and, with `modified_s`, the time of last
    /// modification in whole seconds since the Unix epoch. It is applied to the folder itself, not to what a link in its
    /// place leads to, where the server can say so (on SFTP, `lsetstat@openssh.com`); otherwise it follows a link (the
    /// residual above). Best effort for the caller; `Unsupported` where the server cannot set attributes at all. Never
    /// repeated on a new connection.
    fn set_folder_meta(&self, _path: &RemotePath, _mode: u32, _modified_s: Option<u32>) -> io::Result<()> {
        Err(unsupported())
    }

    /// Removes the file `path`, which the caller made (a temporary file, a probe), when its job is over without it:
    /// best effort, and for a caller that cannot wait or does not report a failure of it. An implementation may do
    /// it in the background (it then keeps the connection until it is done). The default is [`RemoteFs::remove_file`].
    /// Never repeated on a new connection.
    fn discard_file(&self, path: &RemotePath) -> io::Result<()> {
        self.remove_file(path)
    }
}

/// A file of a server opened for reading (see [`RemoteFs::open_read`]). Dropping it releases the server's handle.
pub trait RemoteReader: Send {
    /// Reads at most `buf.len()` bytes, in order, from where the last read stopped. Returns `Ok(0)` only at the end of
    /// the file (the caller's `buf` is not empty), and fails with
    /// `Interrupted` once `cancel` is set (the reader stays usable). Fixed messages, as for [`RemoteFs`].
    fn read(&mut self, buf: &mut [u8], cancel: &AtomicBool) -> io::Result<usize>;

    /// What the server says of the open file now (`fstat`): the size and the times it has at this moment.
    fn meta(&mut self) -> io::Result<RemoteMeta>;
}

/// The answer of a server that does not do what was asked; a fixed message without a path.
fn unsupported() -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, "this server does not support this")
}
