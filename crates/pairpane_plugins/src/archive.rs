//! Reading an archive with a plugin: one warm instance per session.
//!
//! An archive is listed by `entries` and read an entry at a time by `read`, which reads what `entries` was handed, so the
//! instance has to stay between the calls. A session is therefore one store and one instance, dropped with the session, so
//! nothing carries over from one archive (or one operation) to the next. Each call of it still has a time limit and a
//! host-call fuel of its own, set anew before the call; the memory budget is one for the whole session, so what the
//! calls grow adds up and never shrinks.
//!
//! Any call that fails (a trap, a timeout, out of memory, a cancel) ends the session: the instance may be half way
//! through something, so a later read is refused as `RunError::Failed` without entering it.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use wasmtime::Store;

use crate::bindings::archive::Archive;
use crate::engine::{Plugin, Pre, Shared};
use crate::error::RunError;
use crate::run::{Call, CallState, VIEW_HOSTCALL_FUEL, call_in, new_store};
use crate::types::{ArchiveEntry, Limits};
use crate::validate;

/// The most bytes an `entries` call may hand to the host: 16 MiB. The listing is at most 20,000 entries, whose paths are
/// at most 4096 bytes each, which is more than a plugin can fill in 10 s, so a bigger one is a trap (`Failed`).
const ENTRIES_HOSTCALL_FUEL: usize = 16 * 1024 * 1024;

impl Plugin {
    /// Starts a session on an archive: lists it, and keeps the instance for [`ArchiveSession::read`]. `None` when the
    /// plugin cannot read this archive (it answered with nothing). A plugin that is not an archive reader fails with
    /// `RunError::Failed`.
    ///
    /// `name` is the file name only (never a folder path) and `data` the whole archive. One over
    /// `Limits::max_archive_input` is refused with `RunError::InputTooBig` without running the plugin. The session gets
    /// the input plus `Limits::view_memory` of memory (at most `Limits::max_view_memory`) in all, and each call of it
    /// `Limits::archive_time`. The listing is checked (see [`ArchiveEntry`]): more than `Limits::max_archive_entries`
    /// is `TooManyEntries`, a path or a file size that is not usable is `BadListing`. `cancel` is checked about every 10
    /// ms while the plugin runs, in this call and in the reads of the session; once it is set a running call ends with
    /// `RunError::Cancelled`. It is an `Arc` because Wasmtime's callback outlives this borrow.
    ///
    /// The index of an entry in `read` is its place in the listing.
    pub fn open_archive(
        &self,
        name: &str,
        data: &[u8],
        cancel: &Arc<AtomicBool>,
    ) -> Result<Option<(ArchiveSession, Vec<ArchiveEntry>)>, RunError> {
        let Pre::Archive(pre) = &self.pre else {
            return Err(RunError::Failed);
        };

        if data.len() > self.limits.max_archive_input {
            return Err(RunError::InputTooBig);
        }

        let memory = data
            .len()
            .saturating_add(self.limits.view_memory)
            .min(self.limits.max_view_memory);
        let mut call = Call {
            time: self.limits.archive_time,
            memory,
            fuel: ENTRIES_HOSTCALL_FUEL,
        };
        let mut store = new_store(&self.shared, &call, cancel);

        let (instance, raw) = call_in(&self.shared, &mut store, &call, |store| {
            let instance = pre.instantiate(&mut *store)?;
            let raw = instance.call_entries(store, name, data)?;

            Ok((instance, raw))
        })?;

        let Some(raw) = raw else {
            return Ok(None);
        };

        call.fuel = VIEW_HOSTCALL_FUEL;
        let session = ArchiveSession {
            shared: Arc::clone(&self.shared),
            store,
            instance,
            call,
            limits: self.limits,
            dead: false,
        };

        Ok(Some((session, validate::archive_entries(raw, &self.limits)?)))
    }
}

/// One open archive of an archive plugin: the warm instance that listed it. Made by [`Plugin::open_archive`].
pub struct ArchiveSession {
    shared: Arc<Shared>,
    store: Store<CallState>,
    instance: Archive,
    /// What each `read` is allowed.
    call: Call,
    limits: Limits,
    /// A call failed; the instance is not entered again.
    dead: bool,
}

impl ArchiveSession {
    /// The bytes of one entry, by its index in the listing, or `None` when the plugin has nothing for it (it cannot read
    /// that entry; the session goes on). The answer is checked: over `Limits::max_archive_entry` bytes is
    /// `RunError::EntryTooBig`, which fails only that read. The plugin may hand the host at most 65 MiB.
    ///
    /// Any other failure ends the session: this call and every later one is `RunError::Failed` or the reason it ended
    /// (`TimedOut`, `OutOfMemory`, `Cancelled`), and the later ones do not enter the plugin.
    pub fn read(&mut self, index: u32) -> Result<Option<Vec<u8>>, RunError> {
        if self.dead {
            return Err(RunError::Failed);
        }

        let instance = &self.instance;
        let outcome = call_in(&self.shared, &mut self.store, &self.call, |store| {
            instance.call_read(store, index)
        });

        match outcome {
            Ok(raw) => validate::archive_read(raw, &self.limits),
            Err(stop) => {
                self.dead = true;

                Err(stop.into())
            }
        }
    }
}
