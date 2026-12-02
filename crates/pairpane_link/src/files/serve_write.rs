//! The answers to the requests that change what a device is shown, and to `realpath`: a new folder, a folder or a file
//! removed, an item renamed in its folder, a folder given its permissions and time.
//!
//! What a device may do depends on the root it is in (see [`Rights`]): nothing in a read-only one (`readOnly`), only new
//! things in the Inbox, where an item that is removed, renamed or given other permissions must be one the device made
//! ([`Made`](super::made::Made)), or the answer is `dropBox`. Each change is one call on the disk, made on a thread meant
//! for blocking work and answered when it is done. A change never replaces anything. A file that an upload of the device is
//! filling is not renamed, removed or given other permissions (`busy`), whatever the root: the upload is given up by the
//! name it made the file under.

use std::cell::Cell;
use std::io;
use std::sync::Arc;

use iroh::EndpointId;
use pairpane_core::vfs::RemoteKind;
use pairpane_core::vfs::share_root::{ItemId, ShareRoot, is_refused};

use super::access::{self, Place, Rights, Root};
use super::frame::MAX_CONTROL;
use super::guarded;
use super::proto::{Message, WireError};
use super::serve::{Out, Stop, parse_path};
use super::space;
use crate::link::ctx::Ctx;

/// What a request that changes something is about: the root, and the names below it (never none).
pub(super) struct Target {
    pub(super) root: Root,
    pub(super) names: Vec<String>,
}

impl Target {
    /// The place of `path`, which must be below a root that may be changed. Nothing is put at, or taken from, the top (the
    /// top and the roots are not changed by a device), which is told `readOnly`, as that is what it is: the answer
    /// `alreadyExists` would make the engine try another name for it again and again.
    pub(super) fn of(path: &str, roots: &[Root]) -> Result<Self, WireError> {
        let (root, names) = match access::place(&parse_path(path)?, roots)? {
            Place::In { root, names } if !names.is_empty() => (root, names),
            _ => return Err(WireError::ReadOnly),
        };

        if root.rights == Rights::ReadOnly {
            return Err(WireError::ReadOnly);
        }

        Ok(Self { root, names })
    }
}

/// The kind of a failed change: a refusal of the drop box is told from the system's own.
pub(super) fn why(error: &io::Error) -> WireError {
    if is_refused(error) {
        WireError::DropBox
    } else {
        WireError::of_write(error)
    }
}

/// What a device may change in `rights`: in a drop box, what `node` made; and never a file an upload of it is filling, which
/// sets `uploading` when it is the reason an item is refused.
pub(super) fn may<'a>(
    ctx: &'a Ctx,
    node: &'a EndpointId,
    rights: Rights,
    uploading: &'a Cell<bool>,
) -> impl Fn(&ItemId) -> bool + 'a {
    move |id| {
        if ctx.made.is_uploading(node, id) {
            uploading.set(true);

            return false;
        }

        is_allowed(ctx, node, rights, id)
    }
}

/// What a device may make new files and folders in, below the top of a root: in a drop box, a folder the device made (a
/// folder that was there before, or that another device made, is not one: the Inbox may be a folder that holds more than
/// what is received).
pub(super) fn parent_may<'a>(ctx: &'a Ctx, node: &'a EndpointId, rights: Rights) -> impl Fn(&ItemId) -> bool + 'a {
    move |id| is_allowed(ctx, node, rights, id)
}

/// Whether the device may change, or make something in, the item `id` of a root with `rights`: anything in a root that is
/// changed freely, in a drop box only what `node` made.
fn is_allowed(ctx: &Ctx, node: &EndpointId, rights: Rights, id: &ItemId) -> bool {
    rights != Rights::DropBox || ctx.made.contains(node, id)
}

/// The kind of a failed change of an existing item: `busy` when the item is a file being uploaded, else as [`why`].
fn why_not_changed(error: &io::Error, uploading: &Cell<bool>) -> WireError {
    if uploading.get() && is_refused(error) {
        WireError::Busy
    } else {
        why(error)
    }
}

/// The folder of the root to change something that is there already: an Inbox that is not there has nothing in it.
fn open_existing(root: &Root) -> Result<ShareRoot, WireError> {
    access::open_to_change(root)?.ok_or(WireError::NotFound)
}

pub(super) fn refs(names: &[String]) -> Vec<&str> {
    names.iter().map(String::as_str).collect()
}

async fn done(out: &mut Out) -> Result<(), Stop> {
    out.json(&Message::Done {}, MAX_CONTROL).await
}

/// Answers `realpath`: the path as it is, when it leads to something with no link on the way or at its end.
pub(super) async fn realpath(
    ctx: &Arc<Ctx>,
    node: &EndpointId,
    roots: &[Root],
    path: &str,
    out: &mut Out,
) -> Result<(), Stop> {
    let path = parse_path(path)?;

    match access::place(&path, roots)? {
        // The top and a root are there, an Inbox that is not made yet too.
        Place::Top => {}
        Place::In { names, .. } if names.is_empty() => {}
        Place::In { root, names } => {
            let found = guarded::files(ctx, node, move || {
                let share = open_existing(&root)?;

                share.lstat(&refs(&names)).map_err(|error| WireError::of_write(&error))
            })
            .await??;

            match found {
                None => return Err(WireError::NotFound.into()),
                // A link is never followed, so the path is not one that leads where it says.
                Some(meta) if meta.kind == RemoteKind::Link => return Err(WireError::InvalidInput.into()),
                Some(_) => {}
            }
        }
    }

    out.json(&Message::Path(path.as_str().to_owned()), MAX_CONTROL).await
}

/// Answers `mkdir`.
pub(super) async fn mkdir(
    ctx: &Arc<Ctx>,
    node: &EndpointId,
    roots: &[Root],
    (path, mode): (&str, u32),
    out: &mut Out,
) -> Result<(), Stop> {
    let Target { root, names } = Target::of(path, roots)?;
    let work_ctx = Arc::clone(ctx);
    let work_node = *node;

    guarded::files(ctx, node, move || {
        let drop_box = root.rights == Rights::DropBox;
        if drop_box && work_ctx.made.is_full(&work_node) {
            return Err(WireError::Busy);
        }

        let share = access::open_for_new(&root)?;
        if space::folder_is_low(&work_ctx, &share, &refs(&names)) {
            return Err(WireError::NoSpace);
        }

        let allowed = parent_may(&work_ctx, &work_node, root.rights);
        let id = share
            .make_dir(&refs(&names), mode, &allowed)
            .map_err(|error| why(&error))?;
        if drop_box {
            work_ctx.made.add(&work_node, id);
        }

        Ok(())
    })
    .await??;

    done(out).await
}

/// Makes the change `work` to what `path` names, as far as the root allows, and answers `done`. `work` is given the root,
/// the names below it, what the device may change there, and what is to be told of the items that are made, removed or renamed.
async fn change<F>(
    ctx: &Arc<Ctx>,
    node: &EndpointId,
    roots: &[Root],
    path: &str,
    out: &mut Out,
    work: F,
) -> Result<(), Stop>
where
    F: FnOnce(&ShareRoot, &[&str], &dyn Fn(&ItemId) -> bool, (&Ctx, &EndpointId)) -> io::Result<()> + Send + 'static,
{
    let Target { root, names } = Target::of(path, roots)?;
    let (work_ctx, work_node) = (Arc::clone(ctx), *node);

    guarded::files(ctx, node, move || {
        let share = open_existing(&root)?;
        let uploading = Cell::new(false);
        let allowed = may(&work_ctx, &work_node, root.rights, &uploading);

        work(&share, &refs(&names), &allowed, (&work_ctx, &work_node))
            .map_err(|error| why_not_changed(&error, &uploading))
    })
    .await??;

    done(out).await
}

/// Answers `rmdir` (`folder`: the folder goes while it is empty) and `remove` (a file, or a link as itself).
pub(super) async fn remove(
    ctx: &Arc<Ctx>,
    node: &EndpointId,
    roots: &[Root],
    (path, folder): (&str, bool),
    out: &mut Out,
) -> Result<(), Stop> {
    change(
        ctx,
        node,
        roots,
        path,
        out,
        move |share, names, allowed, (ctx, node)| {
            let id = if folder {
                share.remove_dir(names, allowed)
            } else {
                share.remove_file(names, allowed)
            }?;
            ctx.made.forget(node, &id);

            Ok(())
        },
    )
    .await
}

/// Answers `rename`: the item gets the name `to` in its folder, and nothing is replaced.
pub(super) async fn rename(
    ctx: &Arc<Ctx>,
    node: &EndpointId,
    roots: &[Root],
    (path, to): (&str, &str),
    out: &mut Out,
) -> Result<(), Stop> {
    let to = to.to_owned();

    change(
        ctx,
        node,
        roots,
        path,
        out,
        move |share, names, allowed, (ctx, node)| {
            let (from, now) = share.rename(names, &to, allowed)?;
            ctx.made.renamed(node, &from, now);

            Ok(())
        },
    )
    .await
}

/// Answers `setFolderMeta`.
pub(super) async fn set_folder_meta(
    ctx: &Arc<Ctx>,
    node: &EndpointId,
    roots: &[Root],
    (path, mode, modified): (&str, u32, Option<u32>),
    out: &mut Out,
) -> Result<(), Stop> {
    change(ctx, node, roots, path, out, move |share, names, allowed, _| {
        share.set_folder_meta(names, mode, modified, allowed)
    })
    .await
}
