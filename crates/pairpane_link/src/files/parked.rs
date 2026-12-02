//! The uploads of paired devices that were cut off by a lost connection and wait to be taken up again.
//!
//! An upload that can be resumed (see [`Request::Upload`](super::proto::Request)) is told here by the device and its
//! token from the moment its file is made. When its connection is lost the file is not removed but parked: the open
//! file, the hash of what is in it, how many bytes that is, and what the upload was granted. The device may take it up
//! again with `resume`, from a new connection, within [`PARK_WINDOW`]; after that the file is removed, as it is
//! whenever the device is unpaired, what it may reach is changed (see [`Ctx::bump_sharing`](crate::link::ctx::Ctx)) or
//! the folder of the Inbox is, and when the service ends. A token opens nothing for any other device: the device is
//! part of the key.
//!
//! A parked file stays one that an upload is filling (see [`Made`]) for the device that made it: that device is told
//! `busy` when it renames or removes it, and in a drop box it stays what that device made. Another device that may
//! change that folder (full access) can still rename or remove the file, as it may anything else there: a removal
//! checks the item, so a file put in its place is never removed, and the upload that is taken up again writes to the
//! file it has open. Its bytes are on the disk, so the free space that the floor is worked out from (see
//! [`space`](super::space)) already has them taken. What is held is bounded: a device has [`MAX_PER_DEVICE`] files
//! parked, and the service [`MAX_TOTAL`]. A device that parks one more loses its oldest one (the file it is likelier to
//! have given up), and when the service has [`MAX_TOTAL`] the new one is removed instead, so one device cannot push out
//! what another has parked. A file that is taken up and parked again with nothing more in it does not get another
//! window by that, and has one timer however often it is (see [`timer`]).
//!
//! An upload that is under way is in the table too, as taken: the token cannot be resumed by a second connection while
//! the first still runs (`busy`), and a device that asks again before this side has noticed that the connection is lost
//! is told to try again.
//!
//! What leaves the table because of a change (the device was unpaired, what it may reach or the Inbox changed, the
//! service ends) is only taken out of it under the locks that change holds: that alone stops a resume. The files are
//! removed afterwards on a thread of their own (see [`Gone`]), so a disk that does not answer (a share that has gone
//! away) holds up neither those locks, nor the requests of the other devices, nor a quit for more than [`REMOVE_WAIT`].

mod timer;

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use iroh::EndpointId;
use pairpane_core::vfs::share_root::NewFile;
use tokio::sync::oneshot;

use super::access::Root;
use super::made::Made;
use super::proto::WireError;
use super::token::Token;
use crate::link::ctx::{Ctx, lock};

/// How long a parked upload waits for its device.
const PARK_WINDOW: Duration = Duration::from_secs(60);

/// The most uploads one device has parked.
pub(super) const MAX_PER_DEVICE: usize = 4;

/// The most uploads parked for all the devices.
pub(super) const MAX_TOTAL: usize = 64;

/// How long a service that ends waits for the files that were parked to be removed.
const REMOVE_WAIT: Duration = Duration::from_secs(2);

/// How long a parked upload waits: [`PARK_WINDOW`], or what a test says.
#[cfg(not(test))]
fn window(_ctx: &Ctx) -> Duration {
    PARK_WINDOW
}

#[cfg(test)]
fn window(ctx: &Ctx) -> Duration {
    match ctx.hooks.park_window_ms.load(Ordering::Relaxed) {
        0 => PARK_WINDOW,
        millis => Duration::from_millis(millis),
    }
}

/// What an upload has so far: the file, the hash of what is in it, and how many bytes that is.
pub(super) struct Upload {
    pub(super) file: NewFile,
    pub(super) hasher: blake3::Hasher,
    pub(super) bytes: u64,
}

/// An upload that waits for its device.
pub(super) struct Parked {
    pub(super) node: EndpointId,
    pub(super) token: Token,
    /// The root it was made in, as it was granted then, and the names below it.
    pub(super) root: Root,
    pub(super) names: Vec<String>,
    pub(super) upload: Upload,
    /// Which parking this is (a higher one is later), for the oldest to be told.
    generation: u64,
}

impl Parked {
    pub(super) fn new(node: EndpointId, token: Token, (root, names): (Root, Vec<String>), upload: Upload) -> Box<Self> {
        Box::new(Self {
            node,
            token,
            root,
            names,
            upload,
            generation: 0,
        })
    }

    /// Removes the file, and what was noted of it.
    pub(super) fn discard(self, made: &Made) {
        let id = self.upload.file.id().clone();

        #[cfg(test)]
        super::guarded::hold(&made.hang_discard);

        // The file goes when it drops; it is told as gone after that.
        drop(self.upload);
        made.end_upload(&self.node, &id);
        made.forget(&self.node, &id);
    }
}

enum Slot {
    /// The upload is under way on a connection.
    Active,
    Parked(Box<Parked>),
}

#[derive(Default)]
struct Table {
    slots: HashMap<(EndpointId, Token), Slot>,
    /// What waits for each token that was parked (see [`timer`]), which is not what a slot that is under way is.
    timers: HashMap<(EndpointId, Token), timer::Timer>,
    clock: u64,
    /// How many timers were started.
    #[cfg(test)]
    timers_made: usize,
}

impl Table {
    /// The parked uploads of `node`, as (generation, token).
    fn of(&self, node: &EndpointId) -> Vec<(u64, Token)> {
        self.slots
            .iter()
            .filter_map(|((owner, token), slot)| match slot {
                Slot::Parked(parked) if owner == node => Some((parked.generation, *token)),
                _ => None,
            })
            .collect()
    }

    fn parked(&self) -> usize {
        self.slots
            .values()
            .filter(|slot| matches!(slot, Slot::Parked(_)))
            .count()
    }

    fn remove(&mut self, node: &EndpointId, token: Token) -> Option<Box<Parked>> {
        self.timers.remove(&(*node, token));

        match self.slots.remove(&(*node, token))? {
            Slot::Parked(parked) => Some(parked),
            Slot::Active => None,
        }
    }
}

/// Uploads that were taken out of the table and whose files are not removed yet. They are removed on a thread of their own
/// when this is dropped, which only starts the thread, and the ownership noted of them stays until each file is gone.
#[must_use]
pub(crate) struct Gone {
    parked: Vec<Parked>,
    made: Arc<Made>,
}

/// What the removal that [`Gone::start`] began is waited for with.
#[must_use]
pub(crate) struct Removal(oneshot::Receiver<()>);

impl Removal {
    /// Waits at most [`REMOVE_WAIT`] for the files to be gone: a disk that does not answer cannot hold up the end of
    /// the service (the thread goes on without it). With nothing to remove it returns at once.
    pub(crate) async fn finished(self) {
        let _ = tokio::time::timeout(REMOVE_WAIT, self.0).await;
    }
}

/// The files of the uploads that are removed, held until a thread (or the caller) takes them to remove.
type Held = Arc<Mutex<Option<(Vec<Parked>, Option<oneshot::Sender<()>>)>>>;

/// Removes what `held` holds, once, however it is called: each file goes, and then what was noted of it.
fn remove_all(held: &Held, made: &Made) {
    let Some((parked, done)) = lock(held).take() else {
        return;
    };

    for parked in parked {
        parked.discard(made);
    }
    if let Some(done) = done {
        let _ = done.send(());
    }
}

impl Gone {
    fn new(parked: Vec<Parked>, made: &Arc<Made>) -> Self {
        Self {
            parked,
            made: Arc::clone(made),
        }
    }

    /// Starts removing the files, and gives what waits for it. A clean end of the service starts this before it does
    /// anything slow, so the removal goes on meanwhile.
    pub(crate) fn start(mut self) -> Removal {
        let (done, removed) = oneshot::channel();
        self.remove_apart(Some(done));

        Removal(removed)
    }

    /// Starts the thread that removes the files, which says `done` when it has. With nothing to remove `done` is
    /// dropped, which the waiting end reads as done too. A thread that cannot be made is not a reason to leave the
    /// files, or to remove them where the caller stands (it may hold locks): they go on a thread of the runtime for
    /// blocking work, or, with no runtime, here.
    fn remove_apart(&mut self, done: Option<oneshot::Sender<()>>) {
        let parked = std::mem::take(&mut self.parked);
        if parked.is_empty() {
            return;
        }

        let held: Held = Arc::new(Mutex::new(Some((parked, done))));
        let (apart, made) = (Arc::clone(&held), Arc::clone(&self.made));

        #[cfg(test)]
        let no_thread = NO_THREAD.with(std::cell::Cell::get);
        #[cfg(not(test))]
        let no_thread = false;

        let started = if no_thread {
            Err(std::io::Error::other("told to fail by a test"))
        } else {
            std::thread::Builder::new()
                .name("pairpane-parked-removal".to_owned())
                .spawn(move || remove_all(&apart, &made))
        };
        if started.is_ok() {
            return;
        }

        let made = Arc::clone(&self.made);
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => drop(runtime.spawn_blocking(move || remove_all(&held, &made))),
            Err(_) => remove_all(&held, &made),
        }
    }
}

#[cfg(test)]
thread_local! {
    /// Makes the thread that removes files fail to start for [`Gone`] on this thread, as a test says.
    pub(crate) static NO_THREAD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

impl Drop for Gone {
    fn drop(&mut self) {
        self.remove_apart(None);
    }
}

/// The uploads that wait, by device and token.
#[derive(Default)]
pub struct Parking {
    table: Mutex<Table>,
}

impl Parking {
    /// Notes that the upload of `node` under `token` is under way. A token that is in the table is not given twice.
    pub(super) fn begin(&self, node: &EndpointId, token: Token) -> Result<(), WireError> {
        let mut table = lock(&self.table);

        if table.slots.contains_key(&(*node, token)) {
            return Err(WireError::Other);
        }
        table.slots.insert((*node, token), Slot::Active);

        Ok(())
    }

    /// Notes that the upload under `token` that was under way has ended, and is not parked.
    pub(super) fn end(&self, node: &EndpointId, token: Token) {
        let mut table = lock(&self.table);

        if matches!(table.slots.get(&(*node, token)), Some(Slot::Active)) {
            table.slots.remove(&(*node, token));
            table.timers.remove(&(*node, token));
        }
    }

    /// Takes the upload of `node` under `token` up again: it is told as under way. `notFound` when `node` has none under it
    /// (a token of another device is none), `busy` when it is under way on a connection.
    pub(super) fn take(&self, node: &EndpointId, token: Token) -> Result<Box<Parked>, WireError> {
        let mut table = lock(&self.table);
        let slot = table.slots.get_mut(&(*node, token)).ok_or(WireError::NotFound)?;

        if matches!(slot, Slot::Active) {
            return Err(WireError::Busy);
        }

        match std::mem::replace(slot, Slot::Active) {
            Slot::Parked(parked) => Ok(parked),
            Slot::Active => Err(WireError::Busy),
        }
    }

    /// Parks an upload that was under way, for [`window`] from the first time it was parked, or from the last time that
    /// it had more bytes than before (see [`timer`]). The sharing was `epoch` when what the device may do was last
    /// looked at, and a change since (of what any device may reach, which moves the count before it clears the table of
    /// what it forgets) leaves the upload unparked, as does a service that is shut down, and a table that already has
    /// [`MAX_TOTAL`] parked: the count is looked at while the table is locked. The upload is given back when it is not
    /// parked; the task that holds it looks at what the device may do once more after a change, and tries again once,
    /// else its file is removed by whoever drops it.
    pub(super) fn park(&self, ctx: &Arc<Ctx>, mut parked: Box<Parked>, epoch: u64) -> Result<(), Box<Parked>> {
        let (node, token) = (parked.node, parked.token);
        let mut table = lock(&self.table);

        if ctx.closed.load(Ordering::Acquire)
            || ctx.sharing_epoch.load(Ordering::Acquire) != epoch
            || !matches!(table.slots.get(&(node, token)), Some(Slot::Active))
        {
            return Err(parked);
        }

        // The oldest of the device makes room for this one; a full table has no room for another device's.
        let own = table.of(&node);
        let evicted = if own.len() >= MAX_PER_DEVICE {
            own.iter()
                .min_by_key(|(generation, _)| *generation)
                .and_then(|(_, oldest)| table.remove(&node, *oldest))
        } else if table.parked() >= MAX_TOTAL {
            return Err(parked);
        } else {
            None
        };

        table.clock += 1;
        parked.generation = table.clock;
        let bytes = parked.upload.bytes;
        table.slots.insert((node, token), Slot::Parked(parked));
        table.arm(ctx, (node, token), bytes);
        drop(table);

        if let Some(evicted) = evicted {
            evicted.discard(&ctx.made);
        }

        Ok(())
    }

    /// Takes every upload that `node` has parked out of the table, so none can be resumed. The files are removed when the
    /// result is dropped (or by [`Gone::remove_within`]), on a thread of their own: a caller that holds locks takes them
    /// out under those, and has no disk work to wait for.
    pub(crate) fn take_device(&self, made: &Arc<Made>, node: &EndpointId) -> Gone {
        let mut table = lock(&self.table);

        let parked: Vec<Parked> = table
            .of(node)
            .into_iter()
            .filter_map(|(_, token)| table.remove(node, token).map(|boxed| *boxed))
            .collect();

        Gone::new(parked, made)
    }

    /// [`Parking::take_device`] for every device.
    pub(crate) fn take_all(&self, made: &Arc<Made>) -> Gone {
        let mut table = lock(&self.table);

        let keys: Vec<(EndpointId, Token)> = table
            .slots
            .iter()
            .filter(|(_, slot)| matches!(slot, Slot::Parked(_)))
            .map(|(key, _)| *key)
            .collect();
        let parked: Vec<Parked> = keys
            .into_iter()
            .filter_map(|(node, token)| table.remove(&node, token).map(|boxed| *boxed))
            .collect();

        Gone::new(parked, made)
    }

    /// How many uploads `node` has parked.
    #[cfg(test)]
    pub(crate) fn count(&self, node: &EndpointId) -> usize {
        lock(&self.table).of(node).len()
    }

    /// How many uploads are parked.
    #[cfg(test)]
    pub(crate) fn total(&self) -> usize {
        lock(&self.table).parked()
    }
}
