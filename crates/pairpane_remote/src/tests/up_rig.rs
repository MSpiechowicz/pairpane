//! What the upload tests share: the end a writer is given, a file opened, written and looked at on the server's disk, and
//! waiting for what a dropped writer does in the background.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

use pairpane_core::model::{Answer, ConflictInfo, JobId, OpKind, OpsEvent};
use pairpane_core::ops::Request;
use pairpane_core::vfs::{Finished, RemoteFs, RemoteMeta, RemoteWriter, WriteEnd};
use pretty_assertions::assert_eq;

use super::down_rig::{Ended, Rig, tree, wait_until};
use super::{Harness, path};

/// A time that is no one's now.
pub(super) const TIME: u32 = 1_700_000_000;

/// [`TIME`] as the time of a file on the server's disk.
pub(super) fn time() -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(u64::from(TIME))
}

pub(super) fn end() -> WriteEnd {
    WriteEnd {
        mode: 0o644,
        modified_s: Some(TIME),
        sync: false,
    }
}

pub(super) fn open(fs: &dyn RemoteFs, name: &str) -> Box<dyn RemoteWriter> {
    fs.create_new(&path(name), 0o600).expect("created")
}

pub(super) fn on_disk(h: &Harness, name: &str) -> PathBuf {
    h.server.root.path().join(name.trim_start_matches('/'))
}

/// Waits (what a dropped writer does is done in the background) until `done` holds.
pub(super) fn eventually(what: &str, mut done: impl FnMut() -> bool) {
    let started = Instant::now();

    while !done() {
        assert!(started.elapsed() < Duration::from_secs(5), "{what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Writes `content` in pieces of `piece` bytes.
pub(super) fn write_all(writer: &mut dyn RemoteWriter, content: &[u8], piece: usize) {
    let cancel = AtomicBool::new(false);

    for part in content.chunks(piece) {
        writer.write(part, &cancel).expect("written");
    }
}

/// The permission bits of `name` below the server's root; zero where there are none to look at.
pub(super) fn mode_of(h: &Harness, name: &str) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        fs::symlink_metadata(on_disk(h, name))
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777
    }

    #[cfg(not(unix))]
    {
        let _ = (h, name);

        0
    }
}

/// Checks the permission bits of `name`, where the server's file system has them.
pub(super) fn assert_mode(h: &Harness, name: &str, mode: u32) {
    if cfg!(unix) {
        assert_eq!(mode_of(h, name), mode, "{name}");
    }
}

pub(super) fn meta_of(finished: Finished) -> RemoteMeta {
    finished.meta.expect("the file is whole")
}

/// Gives `file` the permission bits `mode`, where the file system has them.
pub(super) fn set_mode(file: &Path, mode: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        fs::set_permissions(file, fs::Permissions::from_mode(mode)).expect("mode");
    }

    #[cfg(not(unix))]
    let _ = (file, mode);
}

/// An upload of `names` of the folder `from` of this computer into the server folder `to` of `fs`.
pub(super) fn upload_of(kind: OpKind, from: &Path, fs: &Arc<dyn RemoteFs>, to: &str, names: &[&str]) -> Request {
    Request::upload(
        kind,
        from.to_owned(),
        names.iter().map(|name| (*name).to_owned()).collect(),
        Arc::clone(fs),
        path(to),
        false,
    )
}

/// Makes `name` (below `base`) with `content`, and the folders above it.
pub(super) fn put_below(base: &Path, name: &str, content: &[u8]) -> PathBuf {
    let file = base.join(name);

    fs::create_dir_all(file.parent().expect("a parent")).expect("folders");
    fs::write(&file, content).expect("file");

    file
}

/// The rig for an upload: its local folder is what is uploaded from.
impl Rig {
    /// An upload of `names` of the rig's local folder into the server folder `to`.
    pub(super) fn upload_request(&self, kind: OpKind, to: &str, names: &[&str]) -> Request {
        upload_of(kind, self.local.path(), &self.fs, to, names)
    }

    /// Runs the upload to its end.
    pub(super) fn upload(&mut self, kind: OpKind, to: &str, names: &[&str]) -> Ended {
        let request = self.upload_request(kind, to, names);

        self.run(request)
    }

    /// Makes `name` (below the rig's local folder) with `content`, and the folders above it.
    pub(super) fn put_local(&self, name: &str, content: &[u8]) -> PathBuf {
        put_below(self.local.path(), name, content)
    }

    /// Waits until the server has received `count` WRITE requests (all connections).
    pub(super) fn wait_for_writes(&self, count: usize) {
        wait_until("the WRITE requests", || {
            self.h.server.counts.writes.load(Ordering::Relaxed) >= count
        });
    }

    /// Waits until `count` WRITE requests have been on their way at once (the server answers one at a time, and reads the
    /// others ahead).
    pub(super) fn wait_for_writes_ahead(&self, count: usize) {
        wait_until("the WRITE requests ahead", || {
            self.h.server.counts.max_writes_in_flight.load(Ordering::Relaxed) >= count
        });
    }

    /// Waits for the question of a name the server has, and answers it for this item only.
    pub(super) fn answer_conflict(&mut self, job: JobId, answer: Answer) -> ConflictInfo {
        let OpsEvent::Conflict { conflict } = self.wait(|event| matches!(event, OpsEvent::Conflict { .. })) else {
            unreachable!("waited for a question");
        };

        self.engine
            .answer(job, conflict.question, answer, false)
            .expect("an open question");

        conflict
    }
}

/// Checks what the server holds below `dir` (relative to its root, as `tree` lists it), the moment the job has ended: the
/// probe, and the old file that a replacement moved aside, are removed by then.
pub(super) fn assert_server_tree(h: &Harness, dir: &str, expected: &[&str]) {
    assert_eq!(tree(&on_disk(h, dir)), expected, "what the server holds in {dir}");
}

/// [`assert_server_tree`], waiting for the tree to be as it should: what a job that failed or was cancelled leaves to be
/// removed (the temporary file of an item) is removed in the background, a moment after the job has ended.
pub(super) fn assert_server_tree_eventually(h: &Harness, dir: &str, expected: &[&str]) {
    let started = Instant::now();
    let found = loop {
        let found = tree(&on_disk(h, dir));

        if found == expected || started.elapsed() > Duration::from_secs(5) {
            break found;
        }

        std::thread::sleep(Duration::from_millis(10));
    };

    assert_eq!(found, expected, "what the server holds in {dir}");
}
