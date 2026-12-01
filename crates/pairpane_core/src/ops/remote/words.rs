//! The words of the checks of `home`, one set for each job (or save) that changes a server: what it says when the folder it
//! works in is not where the walk went, or cannot be checked. Fixed texts, with no path, host or user in them.

/// What a check says when it fails, in the words of the job it protects. A download says what happens to the original it
/// would remove; an upload, what happens to the file it would put on the server; a deletion, a rename and a new folder what
/// happens to the item or the folder they would change; a save, what happens to the file.
pub(super) struct Words {
    /// The server cannot say where a folder is.
    pub(super) no_realpath: &'static str,
    /// The folder is reached through a link that the server does not resolve.
    pub(super) linked: &'static str,
    /// What is on the way to the folder is not a folder.
    pub(super) not_a_folder: &'static str,
    /// The server cannot say where a link points.
    pub(super) no_read_link: &'static str,
    /// Before the change: what is said when the folder is not where the walk went, and when that could not be told.
    pub(super) before: (&'static str, &'static str),
    /// After the change: the same two.
    pub(super) after: (&'static str, &'static str),
}

/// What a move to or from a server refuses with when the server does not tell the exact size and time of a file (see
/// `RemoteFs::can_move`): a move removes the original only after it has seen the copy to be whole and the original
/// unchanged, which needs both. Said before anything is written or removed, with the code `IpcErrorCode::CopyOnly`.
pub const MOVE_NEEDS_EXACT: &str = "This server does not tell the exact size and time of a file, so items cannot be moved to or from it. They can be copied.";

/// What a move to or from a server refuses with when the server tells the exact size and time of a file but the connection
/// is not encrypted (plain FTP): what the comparison sees is only as good as what carries it, and anyone on the way can
/// change both. The same code and the same moment as [`MOVE_NEEDS_EXACT`].
pub const MOVE_NEEDS_SECURE: &str =
    "Items cannot be moved to or from a server reached without encryption. They can be copied.";

/// What an item says that was not copied because the server cannot keep it private: it was asked to be (a mode with no
/// permission for the group or others), the server did not take the mode, and it does not show that the file is private
/// (see `RemoteFs::creates_private`). The copy on the server is removed.
pub(super) const NOT_KEPT_PRIVATE: &str = "Not copied: the server cannot keep this private file private";

/// What the job says when it ends because a folder on the server was seen to be swapped, one for each job that goes on after
/// an item that failed. Fixed texts, with no path in them.
pub(super) const DOWNLOAD_STOPPED: &str =
    "Stopped: the folder on the server changed during the move; nothing more was removed from the server";
pub(super) const UPLOAD_STOPPED: &str =
    "Stopped: the folder on the server changed during the copy; nothing more was written to the server";
pub(super) const DELETE_STOPPED: &str =
    "Stopped: the folder on the server changed while it was being deleted; nothing more was deleted";

/// The words of a move of items from the server.
pub(super) const DOWNLOAD: Words = Words {
    no_realpath: "this server cannot tell where a folder is, so its items cannot be moved",
    linked: "this server does not say where a linked folder really is, so its items cannot be moved through a link",
    not_a_folder: "the items are not in a folder on the server",
    no_read_link: "this server cannot tell where a link points, so its items cannot be moved through one",
    before: (
        "Kept the original: the folder on the server changed while it was moved",
        "Kept the original: it could not be checked after the copy",
    ),
    after: (
        "the folder on the server changed during the removal; something in another folder may have been removed",
        "It was removed, but the folder it was in could not be checked afterwards",
    ),
};

/// The words of a copy or a move of files to the server.
pub(super) const UPLOAD: Words = Words {
    no_realpath: "this server cannot tell where a folder is, so files cannot be copied to it",
    linked: "this server does not say where a linked folder really is, so files cannot be copied into it through a link",
    not_a_folder: "the target is not a folder on the server",
    no_read_link: "this server cannot tell where a link points, so files cannot be copied into a folder through one",
    before: (
        "The folder on the server changed while it was copied to, so the file was not put there",
        "The folder on the server could not be checked before the file was put there",
    ),
    after: (
        "the folder on the server changed while a file was put in it; the file may be in another folder",
        "It was put on the server, but the folder it is in could not be checked afterwards",
    ),
};

/// The words of a deletion on the server.
pub(super) const DELETE: Words = Words {
    no_realpath: "this server cannot tell where a folder is, so its items cannot be deleted",
    linked: "this server does not say where a linked folder really is, so its items cannot be deleted through a link",
    not_a_folder: "the items are not in a folder on the server",
    no_read_link: "this server cannot tell where a link points, so its items cannot be deleted through one",
    before: (
        "Kept it: the folder on the server changed while it was being deleted",
        "Kept it: the folder on the server could not be checked before the removal",
    ),
    after: (
        "the folder on the server changed during the removal; something in another folder may have been removed",
        "It was removed, but the folder it was in could not be checked afterwards",
    ),
};

/// The words of the rename of an item on the server.
pub(super) const RENAME: Words = Words {
    no_realpath: "this server cannot tell where a folder is, so its items cannot be renamed",
    linked: "this server does not say where a linked folder really is, so its items cannot be renamed through a link",
    not_a_folder: "the item is not in a folder on the server",
    no_read_link: "this server cannot tell where a link points, so its items cannot be renamed through one",
    before: (
        "The folder on the server changed, so the item was not renamed",
        "The folder on the server could not be checked before the item was renamed",
    ),
    after: (
        "the folder on the server changed during the rename; something in another folder may have been renamed",
        "It was renamed, but the folder it is in could not be checked afterwards",
    ),
};

/// The words of making a folder on the server.
pub(super) const MAKE_FOLDER: Words = Words {
    no_realpath: "this server cannot tell where a folder is, so folders cannot be made in it",
    linked: "this server does not say where a linked folder really is, so folders cannot be made in it through a link",
    not_a_folder: "the place for the folder is not a folder on the server",
    no_read_link: "this server cannot tell where a link points, so folders cannot be made in a folder through one",
    before: (
        "The folder on the server changed, so the new folder was not made",
        "The folder on the server could not be checked before the folder was made",
    ),
    after: (
        "the folder on the server changed while a folder was made in it; the folder may be in another folder",
        "It was made, but the folder it is in could not be checked afterwards",
    ),
};

/// The words of saving a file on the server (see `save`).
pub(super) const SAVE: Words = Words {
    no_realpath: "this server cannot tell where a folder is, so files cannot be saved in it",
    linked: "this server does not say where a linked folder really is, so files cannot be saved in it through a link",
    not_a_folder: "the file is not in a folder on the server",
    no_read_link: "this server cannot tell where a link points, so files cannot be saved in a folder through one",
    before: (
        "The folder on the server changed, so the file was not saved",
        "The folder on the server could not be checked before the file was saved",
    ),
    after: (
        "the folder on the server changed while the file was saved: the file may be in another folder, and the old one may stay under a name that starts with .pairpane- and ends with .old",
        "It was saved, but the folder it is in could not be checked afterwards",
    ),
};
