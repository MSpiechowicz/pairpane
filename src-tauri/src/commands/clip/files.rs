//! Files on the clipboard, sent to a paired device: they are copied into the device's Inbox, as the jobs of the list of
//! transfers, and the page is told how many items were queued (a name the Inbox already holds is asked about there, as any
//! copy asks). A cut is a copy: the originals stay where they are.
//!
//! The paths of the clipboard are what a program there put, so they are checked before the device is connected to and before
//! anything is queued, and refused with a fixed text that holds no path. Every
//! item must be a file or a folder of this computer with a parent folder that a pane could open; the items are grouped by that
//! parent, in the order they first appear, because a copy takes the names of one folder (one job for each folder, at most
//! [`MAX_FOLDERS`]). A path that is listed twice is one item.
//!
//! No mark of a secret is asked about files (the marks are about the content of the clipboard, and a file is not sent as that).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use pairpane_core::listing::platform;
use pairpane_core::model::{ClipSendOutcome, ConnectOutcome, IpcErrorCode, JobId};
use pairpane_core::vfs::RemoteFs;
use pairpane_link::{Link, NodeId};

use crate::clipboard::backend::FileList;
use crate::commands::devices::connect::{Purpose, connect_for};
use crate::commands::ops::Ops;
use crate::commands::ops::remote::Uploads;
use crate::commands::ops::remote_change::check_takes_changes;
use crate::commands::remote::Remotes;
use crate::error::{CommandError, CommandResult};

/// The most folders that the items of the clipboard may come from: each is a job.
const MAX_FOLDERS: usize = 16;

/// The folder of the device that files are sent into.
const INBOX: &str = "/Inbox";

/// The items of a folder that go: the folder, and the names in it.
type Group = (String, Vec<String>);

/// Queues the copy of `list` into the Inbox of the device `node` (named `name` for the user), and answers how many items.
pub(super) async fn send_files(
    link: Arc<Link>,
    node: NodeId,
    name: &str,
    list: &FileList,
    ops: &Ops,
    remotes: &Remotes,
) -> CommandResult<ClipSendOutcome> {
    // Everything that is known without the device is checked before it is connected to: what is not a file of this computer, a
    // name that cannot be sent, too many items, is no reason to open a connection.
    let groups = group(list)?;
    let items = groups.iter().map(|(_, names)| names.len()).sum::<usize>();
    let uploads = Uploads::check(INBOX, groups)?;

    let ConnectOutcome::Connected { site, .. } = connect_for(link, remotes, node, Purpose::Send).await? else {
        // A device never asks for a secret to be opened as a site.
        return Err(CommandError::new(
            IpcErrorCode::Internal,
            "The device could not be opened.",
        ));
    };
    let fs = remotes.fs_of(site).await?;

    queue_files(ops, fs, name, uploads)?;

    Ok(ClipSendOutcome::Files {
        items: u32::try_from(items).unwrap_or(u32::MAX),
    })
}

/// Queues `uploads` against the files `fs` of the device `name`. A device that takes no changes (a Pairpane from before) is
/// told to update, in the words of what was wanted of it, and nothing is queued; the check is made here so that it is not the
/// words of a change in general that the user reads.
pub(super) fn queue_files(ops: &Ops, fs: Arc<dyn RemoteFs>, name: &str, uploads: Uploads) -> CommandResult<Vec<JobId>> {
    if check_takes_changes(fs.as_ref()).is_err() {
        return Err(CommandError::fixed(
            IpcErrorCode::Unsupported,
            format!("Update Pairpane on {name} to send it files."),
        ));
    }

    ops.queue_uploads(fs, uploads)
}

/// The items of `list` grouped by their parent folder, in the order the folders first appear, or the refusal. The checks are
/// made in this order: what is not a file of this computer (a list that names something elsewhere, a path that is not absolute,
/// a parent that a pane would not open, a name that is not text), then a whole disk, then too many folders.
///
/// Every path is looked at, whatever the clipboard holds (a refusal for any of them is the answer), but only the first
/// [`MAX_FOLDERS`] folders are kept, so the work is linear in the paths and what is held is bounded: a folder that comes
/// after them only makes the answer "too many folders".
pub(super) fn group(list: &FileList) -> CommandResult<Vec<Group>> {
    if list.elsewhere > 0 {
        return Err(not_files());
    }

    let mut folders: Vec<Group> = Vec::new();
    let mut index: HashMap<&str, usize> = HashMap::new();
    let mut seen = HashSet::new();
    let mut whole_disk = false;
    let mut too_many = false;
    for path in &list.paths {
        if !path.is_absolute() {
            return Err(not_files());
        }
        let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
            whole_disk = true;

            continue;
        };
        // The page and the jobs name a folder and an item by text: a path that is not text cannot be sent.
        let (Ok(()), Some(folder), Some(name)) = (platform::check_folder(parent), parent.to_str(), name.to_str())
        else {
            return Err(not_files());
        };

        let position = match index.get(folder) {
            Some(position) => *position,
            None if folders.len() < MAX_FOLDERS => {
                folders.push((folder.to_owned(), Vec::new()));
                index.insert(folder, folders.len() - 1);

                folders.len() - 1
            }
            None => {
                too_many = true;

                continue;
            }
        };
        if seen.insert(path) {
            folders[position].1.push(name.to_owned());
        }
    }

    if whole_disk {
        return Err(CommandError::fixed(
            IpcErrorCode::InvalidInput,
            "A whole disk cannot be sent. Copy what is in it instead.",
        ));
    }
    if too_many {
        return Err(CommandError::fixed(
            IpcErrorCode::InvalidInput,
            format!("Files from more than {MAX_FOLDERS} folders cannot be sent at once."),
        ));
    }

    Ok(folders)
}

fn not_files() -> CommandError {
    CommandError::fixed(
        IpcErrorCode::InvalidInput,
        "Some items on the clipboard are not files on this computer.",
    )
}
