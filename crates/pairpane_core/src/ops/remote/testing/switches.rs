//! How the fake server misbehaves: the switches a test flips, and the kinds of growth a file may have.

use std::collections::VecDeque;
use std::io;
use std::sync::Arc;

use crate::vfs::RemoteKind;

/// When a file that a reader serves grows.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(in super::super) enum Grow {
    #[default]
    Never,
    /// Once the reader has served all it had (the read that says "the end" still does).
    AtEnd,
    /// When the reader is dropped.
    OnClose,
}

/// How the server misbehaves; nothing by default.
#[derive(Default)]
pub(in super::super) struct Switches {
    /// The most bytes one read returns.
    pub(in super::super) short_reads: Option<usize>,
    /// Every read waits for a cancel.
    pub(in super::super) hang_reads: bool,
    /// A reader fails (with `fail_kind`) once it served this many bytes.
    pub(in super::super) fail_after: Option<u64>,
    pub(in super::super) fail_kind: Option<io::ErrorKind>,
    pub(in super::super) grow: Grow,
    /// No file has a time.
    pub(in super::super) no_mtime: bool,
    /// No file or folder has a mode (a server that does not say).
    pub(in super::super) no_mode: bool,
    /// Every removal fails, of a file and of a folder.
    pub(in super::super) fail_remove: bool,
    /// Removing a folder fails (removing a file works).
    pub(in super::super) fail_remove_dir: bool,
    /// The failures of the next removals, of a file or of a folder, one each (`None`: that one works).
    pub(in super::super) remove_errors: VecDeque<Option<io::ErrorKind>>,
    /// Run once, right before the n-th removal, of a file or of a folder, takes effect (the first is number 1).
    pub(in super::super) at_remove: Option<(usize, Arc<dyn Fn() + Send + Sync>)>,
    /// A removal finds nothing there: the item was removed by someone else in the meantime.
    pub(in super::super) remove_finds_nothing: bool,
    pub(in super::super) panic_reads: bool,
    /// What the server says of the size of a file differs by this much from what it sends.
    pub(in super::super) size_skew: i64,
    /// The failures of the next opens, one each (`None`: that open works).
    pub(in super::super) open_errors: VecDeque<Option<io::ErrorKind>>,
    /// Items a listing holds besides the ones in the folder.
    pub(in super::super) extra_entries: Vec<(String, RemoteKind)>,
    /// The server cannot say where a folder is (no `realpath`), or where a link points (no `read_link`).
    pub(in super::super) no_realpath: bool,
    pub(in super::super) no_read_link: bool,
    /// Every listing from the n-th on fails (the first is number 1).
    pub(in super::super) fail_listings_from: Option<usize>,
    /// Run once, when the n-th listing is asked for (the first is number 1), before the listing looks at a cancel.
    pub(in super::super) at_listing: Option<(usize, Arc<dyn Fn() + Send + Sync>)>,
    /// Run once, right after the server removed a file (not a folder).
    pub(in super::super) after_remove: Option<Arc<dyn Fn() + Send + Sync>>,
    /// The server does not tell the exact size and time of a file, so it takes copies but no move (`RemoteFs::can_move`).
    pub(in super::super) copy_only: bool,
    /// With `copy_only`: the reason is that the server is reached without encryption (`RemoteFs::move_refusal`).
    pub(in super::super) unencrypted: bool,
    /// A listing shows files as items of a kind that is neither a file nor a folder.
    pub(in super::super) files_as_other: bool,
    /// Run once, by the first read of a file.
    pub(in super::super) at_first_read: Option<Arc<dyn Fn() + Send + Sync>>,
    /// The server only cleans a path when asked where it is (as some do), and follows no link.
    pub(in super::super) lexical_realpath: bool,
    /// Run once, right after the server said where the folder named here is.
    pub(in super::super) after_realpath: Option<(String, Arc<dyn Fn() + Send + Sync>)>,
    /// The failures of the next files made, one each (`None`: that one works).
    pub(in super::super) create_errors: VecDeque<Option<io::ErrorKind>>,
    /// A writer fails (with `fail_kind`) once it took this many bytes.
    pub(in super::super) fail_writes_after: Option<u64>,
    /// Every write waits for a cancel.
    pub(in super::super) hang_writes: bool,
    pub(in super::super) panic_writes: bool,
    /// Run once, by the first write of a file.
    pub(in super::super) at_first_write: Option<Arc<dyn Fn() + Send + Sync>>,
    /// The server keeps the first byte of each file changed.
    pub(in super::super) corrupt_writes: bool,
    /// Finishing a file fails with this kind (the file is not whole); not the probe an upload lays first.
    pub(in super::super) fail_finish: Option<io::ErrorKind>,
    /// The server makes files with its own default permissions, not the ones asked (`RemoteFs::creates_private` is `false`).
    pub(in super::super) open_files: bool,
    /// The server has said that it takes no mode (`RemoteFs::can_set_mode` is `Some(false)`).
    pub(in super::super) mode_known_unsettable: bool,
    /// The server takes neither the mode nor the time of a file.
    pub(in super::super) refuse_setstat: bool,
    /// The server takes no mode or time of a folder.
    pub(in super::super) refuse_folder_meta: bool,
    /// The server cannot flush a file to its disk.
    pub(in super::super) no_fsync: bool,
    /// A rename replaces what is at its target (a server that does).
    pub(in super::super) replacing_rename: bool,
    /// The failures of the next renames, one each (`None`: that one works).
    pub(in super::super) rename_errors: VecDeque<Option<io::ErrorKind>>,
    /// The n-th rename (the first is number 1) takes effect, and the call then fails with this kind, as when the answer is lost.
    pub(in super::super) lose_rename: Option<(usize, io::ErrorKind)>,
    /// Run once, right before the n-th rename takes effect (the first is number 1).
    pub(in super::super) at_rename: Option<(usize, Arc<dyn Fn() + Send + Sync>)>,
    /// Run once, right after a rename took effect.
    pub(in super::super) after_rename: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Making a folder fails with this kind.
    pub(in super::super) fail_make_dir: Option<io::ErrorKind>,
    /// The server does not tell `A.txt` from `a.txt` (it keeps every name in lower case), `\u{e9}` from `e` and an accent
    /// (composed or not), or `a` from `a.` (it drops trailing dots and spaces).
    pub(in super::super) case_insensitive: bool,
    /// The server takes `\` for a separator, as a server on Windows does, and cleans a path of `..` by its text alone,
    /// out of its own folder if the path says so.
    pub(in super::super) backslash_separator: bool,
    /// The file made next whose name ends so is made, and the call then fails with that kind, as when the connection is
    /// lost before the answer is had (the file is left, with no writer for it).
    pub(in super::super) lose_creation: Option<(&'static str, io::ErrorKind)>,
    /// A file that is discarded is removed a moment after the call returns (see `RemoteFs::discard_file`).
    pub(in super::super) slow_discard: bool,
    /// Every look at one path (`lstat`) from the n-th on fails (the first is number 1).
    pub(in super::super) fail_lstats_from: Option<usize>,
    /// A look (`lstat`) at the file a download lays to tell an alias (its name ends `-probe`) fails with `Unsupported`.
    pub(in super::super) probe_unsupported: bool,
    /// Run once, right after the server answered a look (`lstat`) at the path named here.
    pub(in super::super) after_lstat: Option<(String, Arc<dyn Fn() + Send + Sync>)>,
}
