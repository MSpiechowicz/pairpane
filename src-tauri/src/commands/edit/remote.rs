//! `remote_edit_open` and `remote_edit_save`: a file of a connected server in the built-in editor.
//!
//! Opening reads the file whole into memory (nothing is written to this computer's disk), at most what the editor takes, by
//! `pairpane_core::ops::fetch_server_file`: a link, a folder or anything that is not a regular file is refused and never
//! followed. Right before the read the server is asked where the folder really is (`realpath`): that is the folder the file
//! was opened from, and what a save puts back into and nowhere else; it is asked again right after the read, and a folder that
//! is not the same then (it was swapped for a link and back while the file was read) is not saved into. A server that cannot
//! say, one that does not say the same twice, and a file the server's permissions do not let its owner write, open read-only
//! and are not remembered; an open that ends any other way than as text that may be saved forgets the file. The folder is
//! pinned by the path the server says, not by an identity (SFTP has none): a folder replaced by another at the same path, by
//! someone who may rename it or a folder above it, is not seen (see `pairpane_core::ops::fetch_server_file`).
//!
//! A save writes only a file that this run opened as text ([`ServerEditor`]; the key is the site and the path of the file as
//! text, the value the folder the server said), so the page cannot use it to write a file it never opened in the editor. The
//! core does the rest (`pairpane_core::ops::save_on_server`): a verified temporary file in the file's folder takes the old
//! file's place, the folder is checked before and after each change, and the old file stays as it was whenever any step
//! fails. A save takes a place of the `changes` cap of [`Remotes`], an open one of the two places of its server in the `reads`
//! cap.
//!
//! What the page sent is checked on the command's thread, and a request that fails the check is refused before a thread is
//! taken or the server is asked: the folder is an absolute path, the name is a plain name a server may hold of at most 255
//! bytes, a short alias of another name included (an editor writes under the name, so a server on Windows would write to
//! another file), the encoding is known, and the file was opened. No text sent to the page holds a path, a host or a user.

use std::io;
use std::sync::Arc;

use pairpane_core::edit::{MAX_EDIT, encode_text, open_text_bytes};
use pairpane_core::model::{EditOpened, EditSaveOptions, EditSaved, IpcErrorCode, SiteId};
use pairpane_core::ops::{Expected, Fetched, fetch_server_file, save_on_server};
use pairpane_core::vfs::{RemoteFs, RemotePath};
use pairpane_core::view::is_known_encoding;
use tauri::State;

use super::opened::Opened;
use crate::commands::items::blocking;
use crate::commands::ops::remote::server_folder;
use crate::commands::ops::remote_change::{check_new_name, check_takes_changes, server_change_error};
use crate::commands::remote::Remotes;
use crate::commands::view::remote_file::server_file_error;
use crate::error::{CommandError, CommandResult};

/// Where a file of a server is, to be told again at a save: the site and the path as text.
type Place = (SiteId, String);

/// The files of servers that `remote_edit_open` gave the page as text, each with the folder the server said it is in.
#[derive(Default)]
pub struct ServerEditor {
    opened: Arc<Opened<Place, RemotePath>>,
}

/// Reads the file `name` of the folder `dir` of the server `site` as text for the built-in editor, in the encoding `encoding`
/// labels or the one found from the file. Read-only when the file's mode lets nobody write or the server cannot tell where
/// the folder is; a file bigger than the editor takes is `tooLarge`.
#[tauri::command]
pub async fn remote_edit_open(
    editor: State<'_, ServerEditor>,
    remotes: State<'_, Remotes>,
    site: SiteId,
    dir: String,
    name: String,
    encoding: Option<String>,
) -> CommandResult<EditOpened> {
    editor
        .open(&remotes, (site, dir, name), encoding, MAX_EDIT as u64)
        .await
}

/// Saves `text` over the file `name` of the folder `dir` of the server `site` as `options` say (see
/// `pairpane_core::ops::save_on_server`); only a file that `remote_edit_open` gave as text in this run.
#[tauri::command]
pub async fn remote_edit_save(
    editor: State<'_, ServerEditor>,
    remotes: State<'_, Remotes>,
    site: SiteId,
    dir: String,
    name: String,
    text: String,
    options: EditSaveOptions,
) -> CommandResult<EditSaved> {
    editor.save(&remotes, (site, dir, name), text, options).await
}

impl ServerEditor {
    /// Checks the arguments, reads the file on a blocking thread, at most `most` bytes, and remembers it when it is text that
    /// may be saved.
    pub(super) async fn open(
        &self,
        remotes: &Remotes,
        (site, dir, name): (SiteId, String, String),
        encoding: Option<String>,
        most: u64,
    ) -> CommandResult<EditOpened> {
        let dir = server_folder(&dir)?;
        check_new_name(&name)?;
        // An encoding that is not known is refused before anything is read, as `edit_open` does.
        if encoding.as_deref().is_some_and(|label| !is_known_encoding(label)) {
            return Err(unknown_encoding());
        }
        let fs = remotes.fs_of(site).await?;
        let permit = remotes.begin_read(site)?;
        let opened = Arc::clone(&self.opened);

        blocking(permit, move || {
            read_text(fs.as_ref(), (site, &dir, &name), (encoding.as_deref(), most), &opened)
        })
        .await?
        .map_err(|error| server_file_error(&error))
    }

    /// Checks the arguments and that the file was opened here, then encodes `text` and saves it on a blocking thread.
    pub(super) async fn save(
        &self,
        remotes: &Remotes,
        (site, dir, name): (SiteId, String, String),
        text: String,
        options: EditSaveOptions,
    ) -> CommandResult<EditSaved> {
        let dir = server_folder(&dir)?;
        check_new_name(&name)?;
        if !is_known_encoding(&options.encoding) {
            return Err(unknown_encoding());
        }
        let place = place_of(site, &dir, &name).map_err(|error| server_change_error(&error))?;
        let Some(folder) = self.opened.get(&place) else {
            return Err(CommandError::new(
                IpcErrorCode::Forbidden,
                "only a file opened in the editor is saved: open it again",
            ));
        };
        let fs = remotes.fs_of(site).await?;
        check_takes_changes(fs.as_ref())?;
        let permit = remotes.begin_change()?;

        blocking(permit, move || {
            let bytes = encode_text(&text, &options)?;
            let expected = Expected {
                revision: &options.revision,
                folder: &folder,
                force: options.force,
            };

            save_on_server(fs.as_ref(), &dir, &name, &bytes, &expected)
        })
        .await?
        .map_err(|error| server_change_error(&error))
    }
}

/// Reads the file as text, and remembers it for a save when it is text that may be saved, as `read_file` says; any other end
/// of the open, an error included, forgets it, so that no earlier open of the file allows a save that this one does not.
pub(super) fn read_text(
    fs: &dyn RemoteFs,
    (site, dir, name): (SiteId, &RemotePath, &str),
    (encoding, most): (Option<&str>, u64),
    opened: &Opened<Place, RemotePath>,
) -> io::Result<EditOpened> {
    let place = place_of(site, dir, name)?;

    match read_file(fs, (dir, name), (encoding, most)) {
        Ok((opening, Some(folder))) => {
            opened.remember(place, folder);

            Ok(opening)
        }
        Ok((opening, None)) => {
            opened.forget(&place);

            Ok(opening)
        }
        Err(error) => {
            opened.forget(&place);

            Err(error)
        }
    }
}

/// Reads the file as text, with the folder a save of it goes into: `Some` only for text that may be saved. Where the server
/// says the folder is is asked first and again after the read: a folder swapped for another (and back) in between, which may
/// have made the read one of another folder's file, opens the file read-only, and a save refuses, never saves into the other
/// folder.
fn read_file(
    fs: &dyn RemoteFs,
    (dir, name): (&RemotePath, &str),
    (encoding, most): (Option<&str>, u64),
) -> io::Result<(EditOpened, Option<RemotePath>)> {
    let folder = match fs.realpath(dir) {
        Ok(folder) => Some(folder),
        Err(error) if error.kind() == io::ErrorKind::Unsupported => None,
        Err(error) => return Err(error),
    };

    let fetched = fetch_server_file(fs, dir, name, most, |size| {
        Ok(Vec::with_capacity(usize::try_from(size).unwrap_or_default()))
    })?;
    let (bytes, meta, revision) = match fetched {
        Fetched::Read { into, meta, revision } => (into, meta, revision),
        Fetched::TooLarge { size } => return Ok((EditOpened::TooLarge { size }, None)),
    };

    // Nobody may write it by its mode (a server that tells none is taken to allow it), or no folder to save into, or not the
    // one it was when the read began.
    let writable = meta.mode.is_none_or(|mode| mode & 0o222 != 0);
    let read_only = !writable || !still_there(fs, dir, folder.as_ref());
    let opening = open_text_bytes(name, &bytes, encoding, (read_only, revision))?;
    let saved_into = match (&opening, folder, read_only) {
        (EditOpened::Text { .. }, Some(folder), false) => Some(folder),
        _ => None,
    };

    Ok((opening, saved_into))
}

/// Whether the server still says the folder `dir` is `pinned` (links resolved), which it said before the file was read. No
/// folder said then, or none now, is not.
fn still_there(fs: &dyn RemoteFs, dir: &RemotePath, pinned: Option<&RemotePath>) -> bool {
    pinned.is_some_and(|pinned| fs.realpath(dir).is_ok_and(|now| now == *pinned))
}

/// The key of the file `name` of `dir` of `site` in the registry of the files opened.
pub(super) fn place_of(site: SiteId, dir: &RemotePath, name: &str) -> io::Result<Place> {
    Ok((site, dir.join(name)?.as_str().to_owned()))
}

fn unknown_encoding() -> CommandError {
    CommandError::new(IpcErrorCode::InvalidInput, "the encoding is not known")
}
