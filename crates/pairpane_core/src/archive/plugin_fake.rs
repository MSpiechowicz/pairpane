//! A fake plugin for the tests of archives that a plugin reads: it lists fixed entries and serves fixed data, and keeps
//! what it was told.

use std::io;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use pretty_assertions::assert_eq;

use crate::model::PluginRef;

use super::{ArchivePlugin, Opened, PluginEntry, PluginSession, ReadFile, cancelled};

/// The bytes of the archive every fake expects to be handed.
pub(crate) const ARCHIVE: &[u8] = b"the archive";

pub(crate) fn reference() -> PluginRef {
    PluginRef {
        id: "fake".to_owned(),
        hash: "a".repeat(64),
    }
}

pub(crate) fn entry(path: &str, dir: bool, size: u64) -> PluginEntry {
    PluginEntry {
        path: path.to_owned(),
        dir,
        size,
        modified: if dir { None } else { Some(1_000) },
    }
}

/// A plugin that lists `entries` and serves `data[position]`; what it was told is kept.
pub(crate) struct Fake {
    pub(crate) plugin: PluginRef,
    pub(crate) entries: Mutex<Vec<PluginEntry>>,
    pub(crate) data: Vec<Vec<u8>>,
    /// A read of this position fails with this kind of error.
    pub(crate) broken: Option<(u32, io::ErrorKind)>,
    /// Refuses to open anything, before it asks for the file (as a plugin that is turned off does).
    pub(crate) refuses: bool,
    pub(crate) opened: AtomicU32,
    pub(crate) named: Mutex<Vec<String>>,
}

impl Fake {
    /// `a.txt`, the folder `d` with `d/b.txt`, and an entry with an unsafe name.
    pub(crate) fn new() -> Self {
        Self {
            plugin: reference(),
            entries: Mutex::new(vec![
                entry("a.txt", false, 5),
                entry("d/", true, 0),
                entry("d/b.txt", false, 4),
                entry("../evil", false, 3),
            ]),
            data: vec![b"alpha".to_vec(), Vec::new(), b"beta".to_vec(), b"bad".to_vec()],
            broken: None,
            refuses: false,
            opened: AtomicU32::new(0),
            named: Mutex::new(Vec::new()),
        }
    }

    pub(crate) fn list(&self, entries: Vec<PluginEntry>) {
        *self.entries.lock().expect("lock") = entries;
    }
}

pub(crate) struct Session {
    data: Vec<Vec<u8>>,
    broken: Option<(u32, io::ErrorKind)>,
}

impl PluginSession for Session {
    fn read(&mut self, ordinal: u32) -> io::Result<Vec<u8>> {
        match self.broken {
            Some((at, kind)) if at == ordinal => Err(io::Error::new(kind, "the fake cannot read this")),
            _ => self
                .data
                .get(ordinal as usize)
                .cloned()
                .ok_or_else(|| io::Error::other("no such entry")),
        }
    }
}

impl ArchivePlugin for Fake {
    fn plugin(&self) -> &PluginRef {
        &self.plugin
    }

    fn open(&self, name: &str, data: &mut ReadFile<'_>, cancel: &Arc<AtomicBool>) -> Opened {
        if cancel.load(Ordering::Relaxed) {
            return Err(cancelled());
        }

        if self.refuses {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "the fake is turned off"));
        }

        assert_eq!(data()?, ARCHIVE, "the plugin gets the whole file");
        self.opened.fetch_add(1, Ordering::Relaxed);
        self.named.lock().expect("lock").push(name.to_owned());

        let session = Session {
            data: self.data.clone(),
            broken: self.broken,
        };

        Ok((Box::new(session), self.entries.lock().expect("lock").clone()))
    }
}
