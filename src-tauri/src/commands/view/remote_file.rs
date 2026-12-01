//! `remote_view_open`: a file of a connected server opened in the viewer.
//!
//! The viewer reads a file at offsets, so the file is copied first, as an entry of an archive is (see `private_temp`): into a
//! file of a private temporary folder, opened as a session like `view_open` does, and deleted at once. The file is shown
//! under the server's name, size and time; the copy is named for the local disk (see [`local_name`]), which only the kind
//! the viewer finds depends on. What is copied is read by `pairpane_core::ops::fetch_server_file`: a link, a folder or
//! anything that is not a regular file is refused and never followed, a file over [`MAX_VIEW_ENTRY`] is not copied, a file
//! that grows or shrinks while it is read is refused, and a copy that would leave the temporary volume with less than the
//! reserve is not made.
//!
//! What the page sent is checked on the command's thread (the folder, the name, the site), and the server is asked on a
//! blocking thread that holds one of the two places of that server in the `reads` cap of [`Remotes`]: a server that does not
//! answer keeps its thread, and a read is not cancelled, only bound by the limits of the pool's requests. No text sent to the
//! page holds a path, a host or a user.

use std::fs::File;
use std::io::{self, Write};

use pairpane_core::archive::MAX_VIEW_ENTRY;
use pairpane_core::listing::platform;
use pairpane_core::model::{IpcErrorCode, SiteId, ViewOpened};
use pairpane_core::ops::{Fetched, fetch_server_file, mark_downloaded};
use pairpane_core::vfs::{RemoteFs, RemotePath};
use pairpane_core::view::{self as files, Opened, refusal};
use tauri::State;

use super::Viewer;
use super::private_temp::{Scratch, has_room};
use crate::commands::items::blocking;
use crate::commands::ops::remote::server_folder;
use crate::commands::ops::remote_change::{check_deleted_name, code_of};
use crate::commands::remote::Remotes;
use crate::error::{CommandError, CommandResult};

const TOO_BIG: &str = "This file is too big to view from the server \u{2014} copy it here first (F5)";

const NO_ROOM: &str = "Not enough free space to view this file \u{2014} copy it here first (F5)";

const NOT_COPIED: &str = "the file cannot be copied here to view";

/// The longest stem, in bytes, and extension, in characters, a copy is named with.
const MAX_STEM: usize = 100;
const MAX_EXTENSION: usize = 16;

/// Opens the file `name` of the folder `dir` of the server `site` for viewing and returns its session, like `view_open`: its
/// name, size and time are the server's. A link, a folder, anything that is not a regular file, a file over 512 MiB and a
/// name a server on Windows reads as another item are refused; a site that is not connected is a fixed error.
#[tauri::command]
pub async fn remote_view_open(
    viewer: State<'_, Viewer>,
    remotes: State<'_, Remotes>,
    site: SiteId,
    dir: String,
    name: String,
) -> CommandResult<ViewOpened> {
    viewer.open_server_file(&remotes, site, dir, name).await
}

impl Viewer {
    /// Checks the arguments, copies the file on a blocking thread and starts a session on the copy.
    pub(super) async fn open_server_file(
        &self,
        remotes: &Remotes,
        site: SiteId,
        dir: String,
        name: String,
    ) -> CommandResult<ViewOpened> {
        let dir = server_folder(&dir)?;
        check_deleted_name(&name)?;
        let fs = remotes.fs_of(site).await?;
        let permit = remotes.begin_read(site)?;

        let opened = blocking(permit, move || open_capped(fs.as_ref(), &dir, &name, MAX_VIEW_ENTRY))
            .await?
            .map_err(|error| server_file_error(&error))?;

        Ok(self.start(opened))
    }
}

/// Copies the file `name` of `dir` of the server, at most `most` bytes, into a private temporary file, opens it for the
/// viewer and deletes it, under the server's name and time.
pub(super) fn open_capped(fs: &dyn RemoteFs, dir: &RemotePath, name: &str, most: u64) -> io::Result<Opened> {
    let local = local_name(name);

    let fetched = fetch_server_file(fs, dir, name, most, |size| {
        if !has_room(platform::free_space(&std::env::temp_dir()), size) {
            return Err(refusal(io::ErrorKind::Other, NO_ROOM));
        }

        Copy::create(&local)
    })?;
    let Fetched::Read { into, meta, .. } = fetched else {
        return Err(refusal(io::ErrorKind::InvalidInput, TOO_BIG));
    };

    // The file is closed before it is opened again for the session, and the scratch folder is removed when this ends: the
    // session holds the open handle.
    let Copy { file, scratch } = into;
    drop(file);

    let mut opened = files::open(&scratch.folder, &local)?;
    opened.name = name.to_owned();
    opened.modified = meta.modified_ms;

    Ok(opened)
}

/// The copy being written: the file and the folder it is in, which goes with it (the file is closed first).
struct Copy {
    file: File,
    scratch: Scratch,
}

impl Copy {
    fn create(local: &str) -> io::Result<Self> {
        let scratch = Scratch::create(local).map_err(not_copied)?;
        let file = scratch.open_file().map_err(not_copied)?;
        // Should the copy outlive the viewer (Windows cannot always delete it), it is still known as downloaded.
        mark_downloaded(&file, &scratch.folder.join(local));

        Ok(Self { file, scratch })
    }
}

impl Write for Copy {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.file.write(bytes).map_err(not_copied)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush().map_err(not_copied)
    }
}

/// A failure of this computer's disk, as a fixed text: what the system says may name a path.
fn not_copied(error: io::Error) -> io::Error {
    tracing::debug!(kind = ?error.kind(), "copying a file of a server for the viewer failed");

    refusal(io::ErrorKind::Other, NOT_COPIED)
}

/// A name for the copy of a file called `server` on this computer's disk: one plain name of at most [`MAX_STEM`] bytes and an
/// extension of [`MAX_EXTENSION`] letters and digits, kept because the viewer tells what a file is by it. A character a
/// disk of Windows does not take is `_`, a trailing dot or space goes, a name Windows reads as a device gets a `_` before it,
/// and a name with nothing left is `file`.
pub(super) fn local_name(server: &str) -> String {
    let (stem, extension) = match server.rsplit_once('.') {
        Some((stem, extension))
            if (1..=MAX_EXTENSION).contains(&extension.len())
                && extension.chars().all(|c| c.is_ascii_alphanumeric()) =>
        {
            (stem, Some(extension))
        }
        _ => (server, None),
    };

    let mut kept = String::new();
    for c in stem.chars() {
        let c = if c.is_control() || "/\\:*?\"<>|".contains(c) {
            '_'
        } else {
            c
        };

        if kept.len() + c.len_utf8() > MAX_STEM {
            break;
        }
        kept.push(c);
    }

    let mut name = kept.trim_end_matches(['.', ' ']).to_owned();
    if name.is_empty() {
        name.push_str("file");
    }
    if let Some(extension) = extension {
        name.push('.');
        name.push_str(extension);
    }
    if platform::is_reserved_windows_name(&name) {
        name.insert(0, '_');
    }

    name
}

/// What the page is told when reading a file of a server fails, to view it or to edit it. An error with a text of its own
/// (made by the core, the pool or the viewer: fixed, with no path, host, user or secret in it) keeps its text and gets the
/// code its kind says; a file or folder that is gone and a refusal of the server have a text here, and an error of this
/// computer's system, which has no text of its own, a generic one. The details go to the log.
pub(in crate::commands) fn server_file_error(error: &io::Error) -> CommandError {
    tracing::debug!(kind = ?error.kind(), "reading a file of a server failed");

    match error.kind() {
        io::ErrorKind::NotFound => CommandError::new(
            IpcErrorCode::NotFound,
            "This file or its folder no longer exists on the server.",
        ),
        io::ErrorKind::PermissionDenied => {
            CommandError::new(IpcErrorCode::Io, "The server does not allow you to read this file.")
        }
        kind if error.get_ref().is_some() => CommandError::fixed(code_of(kind), error.to_string()),
        _ => CommandError::new(IpcErrorCode::Io, "the file cannot be read from the server"),
    }
}
