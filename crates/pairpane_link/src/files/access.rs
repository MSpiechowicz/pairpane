//! What a device that asks sees: the roots it is granted now, and which of them a path belongs to.
//!
//! A path is `/<root>/<names…>`. The roots are the Inbox (always), and then either the folders the user shared with the
//! device by their names, or, with full access, `Home` and the whole disk (`Computer` on Unix, one `Drive X` for each
//! local drive on Windows) in place of them. The first name of a path must be exactly one of them, and it is looked at
//! again for every request, so a device never keeps what it was once allowed.
//!
//! What no device sees: the data folder of this service, told by what it is each time (so one that was deleted and made
//! again is hidden too); on Unix, in every root, `/proc`, `/sys` and `/dev`, which are not files but the system's own
//! views and devices (a folder shared or a home folder that is `/` does not show them), and `/run` in `Computer`; and
//! nothing through a link, which is never followed. The Inbox is a folder nobody picked, so a link in its place is not
//! followed either: it is taken as not there.
//!
//! What a device may do in a root is its [`Rights`]: the Inbox only takes new things (a drop box), a shared folder is
//! changed only when it was shared as writable, and `Home` and the disk are changed under full access.

use std::io;
use std::path::PathBuf;
use std::sync::Arc;
#[cfg(test)]
use std::sync::atomic::Ordering;

use iroh::EndpointId;
use pairpane_core::listing::platform::{is_plain_name, is_unsafe_name};
use pairpane_core::model::ShareAccess;
use pairpane_core::vfs::share_root::{Hidden, ShareRoot};
use pairpane_core::vfs::{RemoteKind, RemoteMeta, RemotePath};

use super::guarded;
use super::proto::WireError;
use crate::link::ctx::Ctx;
use crate::sharing::{HOME_ROOT, INBOX_ROOT};

/// What the name of a drive of Windows starts with.
const DRIVE_PREFIX: &str = "Drive ";

/// What a device may do in a root.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Rights {
    /// Nothing is changed.
    ReadOnly,
    /// New files and folders are made, and only what the device made itself is renamed, removed or given other
    /// permissions or time (see [`Made`](super::made::Made)).
    DropBox,
    /// Anything is changed.
    Full,
}

impl Rights {
    /// The permissions a device may give a folder it makes or changes here: in a drop box, nothing that lets the group or the
    /// others write in it (a folder that is shared by what the Inbox is, not by what the sender asks).
    pub(super) fn folder_mode(self, mode: u32) -> u32 {
        if self == Self::DropBox { mode & 0o755 } else { mode }
    }

    /// The permissions a device may give a file it sends here: in a drop box, no execute bit (a file from another computer is
    /// not made one that runs) and nothing that lets the group or the others write to it.
    pub(super) fn file_mode(self, mode: u32) -> u32 {
        if self == Self::DropBox { mode & 0o644 } else { mode }
    }
}

/// One folder a device is shown at the top.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Root {
    /// The name the device asks for it by.
    pub(super) name: String,
    /// Where it is on this computer; `None` for an Inbox that has no folder.
    pub(super) path: Option<PathBuf>,
    /// The Inbox is an empty folder while its folder is missing; no other root is.
    pub(super) is_inbox: bool,
    /// What is not there for the device in any root.
    pub(super) hidden: Arc<Hidden>,
    /// What the device may do in it.
    pub(super) rights: Rights,
}

/// What a request is about.
pub(super) enum Place {
    /// The top, `/`, which holds the roots.
    Top,
    /// Something in a root: the root itself for no names.
    In { root: Root, names: Vec<String> },
}

/// What a folder is that this computer makes up (the top, and an Inbox that is not there).
pub(super) fn folder_meta() -> RemoteMeta {
    RemoteMeta {
        kind: RemoteKind::Dir,
        size: 0,
        modified_ms: None,
        mode: None,
    }
}

/// The roots a device is granted now, `None` when it is not paired. `path` is what the request is about, and the roots
/// are worked out for that: for the top, all of them; for a path, only the root it starts at (the others are not looked
/// at, so a root that does not answer holds up the requests about it only). The drives of Windows are asked of the system
/// only when the top or a drive is (see [`wants_drives`]). This reads the device list and the sharing file, and opens the
/// roots, so it runs on a thread meant for blocking work, one of the few that `node` may have (see [`guarded`]); `busy`
/// when it has none to spare, or when this does not return in time.
pub(super) async fn roots(ctx: &Arc<Ctx>, node: &EndpointId, path: &str) -> Result<Option<Vec<Root>>, WireError> {
    let work_ctx = Arc::clone(ctx);
    let work_node = *node;
    let path = path.to_owned();

    guarded::run(ctx, node, move || compute(&work_ctx, &work_node, &path)).await
}

/// The name of the root `path` is about: its first name. `None` for the top.
fn first_name(path: &str) -> Option<&str> {
    path.split('/').find(|name| !name.is_empty())
}

/// Whether a request for `path` may be about a drive: the top, which lists them, or a path that starts at one (`Drive C`).
/// Anything else is not, so the system is not asked for the drives.
pub(super) fn wants_drives(path: &str) -> bool {
    match first_name(path) {
        None => true,
        Some(first) => first.starts_with(DRIVE_PREFIX),
    }
}

impl Root {
    /// A root that is a folder somebody shared, or the user's disk.
    fn shared(name: String, path: PathBuf, hidden: &Arc<Hidden>, rights: Rights) -> Self {
        Self {
            name,
            path: Some(path),
            is_inbox: false,
            hidden: Arc::clone(hidden),
            rights,
        }
    }

    /// Whether `other` is the same folder under the same name: the rights are left out, so a folder that becomes
    /// writable or read-only is still the one a read is under way in. What is hidden is not looked at: it is told by asking
    /// the disk (see [`rights_now`]).
    fn same_folder(&self, other: &Self) -> bool {
        self.name == other.name && self.path == other.path && self.is_inbox == other.is_inbox
    }
}

fn compute(ctx: &Ctx, node: &EndpointId, path: &str) -> Option<Vec<Root>> {
    // The data folder is looked at again for each request: it may have been deleted and made again since the start.
    let hidden = &Arc::new(without_system_views(ctx.hidden_now()));
    let mut roots = build(ctx, node, path, hidden, |hidden| disk_roots(hidden, wants_drives(path)))?;

    // A folder that is the data folder, or inside it, is not granted, whatever the sharing file says.
    roots.retain(|root| {
        #[cfg(test)]
        ctx.hooks.roots_checked.fetch_add(1, Ordering::Relaxed);

        root.is_inbox || !root.path.as_deref().is_some_and(|path| hidden.covers(path))
    });

    Some(roots)
}

/// The roots the device is granted for a request about `path`, from what is in memory (the device list and the sharing file),
/// with `hidden` for what they do not show: no root is opened. `disks` makes the roots of the disk under full access.
fn build(
    ctx: &Ctx,
    node: &EndpointId,
    path: &str,
    hidden: &Arc<Hidden>,
    disks: impl FnOnce(&Arc<Hidden>) -> Vec<Root>,
) -> Option<Vec<Root>> {
    let (sharing, inbox) = ctx.granted(node)?;
    let named = first_name(path);

    let mut roots = vec![Root {
        name: INBOX_ROOT.to_owned(),
        path: inbox.or_else(|| ctx.default_inbox.clone()),
        is_inbox: true,
        hidden: Arc::clone(hidden),
        rights: Rights::DropBox,
    }];

    match sharing.access {
        ShareAccess::Inbox => {}
        ShareAccess::Folders => roots.extend(sharing.folders.into_iter().map(|folder| {
            let rights = if folder.writable {
                Rights::Full
            } else {
                Rights::ReadOnly
            };

            Root::shared(folder.name, PathBuf::from(folder.path), hidden, rights)
        })),
        ShareAccess::Full => {
            if let Some(home) = &ctx.home {
                roots.push(Root::shared(HOME_ROOT.to_owned(), home.clone(), hidden, Rights::Full));
            }
            roots.extend(disks(hidden));
        }
    }

    // A request about a root is told about that root only: the others are not opened to be looked at.
    if let Some(name) = named {
        roots.retain(|root| root.name == name);
    }

    Some(roots)
}

/// What the device may do in `root` now, `None` when it is not (any more) granted the same folder under the same name, or is
/// not paired. This is worked out from what is in memory alone, for a read or an upload that is under way to look again:
/// no folder is opened and the disk is not asked, so it needs no place among the blocking calls of the device (see
/// [`guarded::quick`]). What a request does is looked at on the disk too, and the data folder is not looked at here.
pub(super) fn rights_now(ctx: &Ctx, node: &EndpointId, root: &Root) -> Option<Rights> {
    let found = build(ctx, node, &format!("/{}", root.name), &ctx.hidden, |hidden| {
        named_disk(hidden, &root.name)
    })?;

    found
        .into_iter()
        .find(|now| now.same_folder(root))
        .map(|now| now.rights)
}

/// What no root shows of the system: its views and its devices, which are not files and are never finished
/// (`/proc/self/environ` tells the secrets of the running program, `/dev/zero` never ends). Whatever the folder is that a
/// root leads to, they are not there: a share of `/` does not have them either.
#[cfg(unix)]
fn without_system_views(hidden: Hidden) -> Hidden {
    const VIEWS: [&str; 3] = ["/proc", "/sys", "/dev"];

    let paths: Vec<&std::path::Path> = VIEWS.iter().map(std::path::Path::new).collect();

    hidden.with_existing(&paths)
}

#[cfg(windows)]
fn without_system_views(hidden: Hidden) -> Hidden {
    hidden
}

/// What `Computer` does not show of `/` besides: the runtime folder, where programs keep their sockets and keys. A folder
/// that is shared from below it (`/run/media`, a drive that was mounted) is shown as it was chosen.
#[cfg(unix)]
fn disk_roots(hidden: &Arc<Hidden>, _drives: bool) -> Vec<Root> {
    let hidden = Arc::new(hidden.with_existing(&[std::path::Path::new("/run")]));

    vec![Root::shared(
        crate::sharing::COMPUTER_ROOT.to_owned(),
        PathBuf::from("/"),
        &hidden,
        Rights::Full,
    )]
}

/// The root of the disk called `name`, made from the name alone (`Computer`, `Drive C`): the disk is not asked.
#[cfg(unix)]
fn named_disk(hidden: &Arc<Hidden>, _name: &str) -> Vec<Root> {
    vec![Root::shared(
        crate::sharing::COMPUTER_ROOT.to_owned(),
        PathBuf::from("/"),
        hidden,
        Rights::Full,
    )]
}

#[cfg(windows)]
fn named_disk(hidden: &Arc<Hidden>, name: &str) -> Vec<Root> {
    let letter = name.strip_prefix(DRIVE_PREFIX).and_then(|letter| letter.chars().next());

    letter
        .filter(char::is_ascii_alphabetic)
        .map(|letter| {
            Root::shared(
                name.to_owned(),
                PathBuf::from(format!("{letter}:\\")),
                hidden,
                Rights::Full,
            )
        })
        .into_iter()
        .collect()
}

/// One root for each local fixed or removable drive, `Drive C` for `C:\`; none when the request is not about a drive (the
/// system is slow to tell them, and every request is looked at again).
#[cfg(windows)]
fn disk_roots(hidden: &Arc<Hidden>, drives: bool) -> Vec<Root> {
    if !drives {
        return Vec::new();
    }

    pairpane_core::volumes::windows::list()
        .into_iter()
        .filter_map(|found| {
            let bytes = found.volume.path.as_bytes();
            let is_drive = bytes.len() == 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';

            is_drive.then(|| {
                Root::shared(
                    format!("{DRIVE_PREFIX}{}", char::from(bytes[0]).to_ascii_uppercase()),
                    PathBuf::from(&found.volume.path),
                    hidden,
                    Rights::Full,
                )
            })
        })
        .collect()
}

/// Which root `path` is in. Every name must be one plain name (`InvalidInput`), and the first one must be a root that is
/// granted (`NotFound`; a root that is not granted is never told apart from one that is not there).
pub(super) fn place(path: &RemotePath, roots: &[Root]) -> Result<Place, WireError> {
    let names: Vec<&str> = path.components().collect();

    if names.iter().any(|name| !is_plain_name(name) || is_unsafe_name(name)) {
        return Err(WireError::InvalidInput);
    }

    let Some((first, rest)) = names.split_first() else {
        return Ok(Place::Top);
    };
    let root = roots
        .iter()
        .find(|root| root.name == *first)
        .ok_or(WireError::NotFound)?;

    Ok(Place::In {
        root: root.clone(),
        names: rest.iter().map(|name| (*name).to_owned()).collect(),
    })
}

/// Opens the folder of a root. `None` when it is an Inbox whose folder is not there, which is an empty folder.
pub(super) fn open(root: &Root) -> Result<Option<ShareRoot>, WireError> {
    open_as(root, WireError::of)
}

/// [`open`] for a request that changes something: a failure is told as a change would tell it (never `unsupported`).
pub(super) fn open_to_change(root: &Root) -> Result<Option<ShareRoot>, WireError> {
    open_as(root, WireError::of_write)
}

fn open_as(root: &Root, kind: fn(&io::Error) -> WireError) -> Result<Option<ShareRoot>, WireError> {
    let Some(path) = &root.path else {
        return missing(root);
    };
    // The Inbox is not a folder somebody picked, so a link at its place is not followed.
    let opened = if root.is_inbox {
        ShareRoot::open_hiding_no_follow(path, &root.hidden)
    } else {
        ShareRoot::open_hiding(path, &root.hidden)
    };

    match opened {
        Ok(share) => Ok(Some(share)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => missing(root),
        Err(error) => Err(kind(&error)),
    }
}

/// Opens the folder of a root to make something in it: the Inbox is made when it is not there (one level, readable by the
/// owner only, and a link or a file at its place is refused). A folder that is not there is `NotFound`, as for a read.
pub(super) fn open_for_new(root: &Root) -> Result<ShareRoot, WireError> {
    let Some(path) = &root.path else {
        return Err(WireError::NotFound);
    };
    let opened = if root.is_inbox {
        ShareRoot::open_or_make_no_follow(path, &root.hidden)
    } else {
        ShareRoot::open_hiding(path, &root.hidden)
    };

    opened.map_err(|error| WireError::of_write(&error))
}

fn missing(root: &Root) -> Result<Option<ShareRoot>, WireError> {
    if root.is_inbox {
        Ok(None)
    } else {
        Err(WireError::NotFound)
    }
}

#[cfg(test)]
mod tests {
    use super::wants_drives;

    #[test]
    fn the_drives_are_asked_of_the_system_only_for_the_top_and_for_a_drive() {
        for path in ["/", "", "//", "/Drive C", "/Drive C/Users/me", "//Drive D"] {
            assert!(wants_drives(path), "{path}");
        }

        for path in ["/Inbox", "/Home/Drive C", "/Photos/a.txt", "/Computer/proc", "/Drives"] {
            assert!(!wants_drives(path), "{path}");
        }
    }
}
