//! A file of the fake server open for writing, and the calls that make files and folders on its disk.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, UNIX_EPOCH};

use crate::vfs::{Finished, RemoteWriter, WriteEnd};

use super::{Shared, describe};

/// Makes the file `path`, which must not exist (nothing there is opened, a link included), for writing with `mode`.
#[cfg(unix)]
pub(super) fn open_new(path: &Path, mode: u32) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;

    OpenOptions::new().write(true).create_new(true).mode(mode).open(path)
}

#[cfg(not(unix))]
pub(super) fn open_new(path: &Path, _mode: u32) -> io::Result<File> {
    OpenOptions::new().write(true).create_new(true).open(path)
}

/// Makes the folder `path`, which must not exist, with `mode`.
pub(super) fn make_folder(path: &Path, mode: u32) -> io::Result<()> {
    #[cfg_attr(not(unix), allow(unused_mut, reason = "the mode is set on Unix only"))]
    let mut builder = fs::DirBuilder::new();

    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;

        builder.mode(mode);
    }
    #[cfg(not(unix))]
    let _ = mode;

    builder.create(path)
}

/// Gives the file or folder `path` the permission bits `mode`.
pub(super) fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        fs::set_permissions(path, fs::Permissions::from_mode(mode & 0o777))
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);

        Ok(())
    }
}

/// A file of the server open for writing. Dropped before it was finished whole, it removes its file, as a server's writer does.
pub(super) struct Writer {
    file: File,
    disk: PathBuf,
    shared: Arc<Shared>,
    taken: u64,
    started: bool,
    whole: bool,
}

impl Writer {
    pub(super) fn new(file: File, disk: PathBuf, shared: Arc<Shared>) -> Self {
        Self {
            file,
            disk,
            shared,
            taken: 0,
            started: false,
            whole: false,
        }
    }
}

impl RemoteWriter for Writer {
    fn write(&mut self, buf: &[u8], cancel: &AtomicBool) -> io::Result<()> {
        let (hook, hang, limit, kind, corrupt) = {
            let mut switches = self.shared.switches();
            assert!(!switches.panic_writes, "the server broke");

            let hook = if self.started {
                None
            } else {
                switches.at_first_write.take()
            };

            (
                hook,
                switches.hang_writes,
                switches.fail_writes_after,
                switches.fail_kind.unwrap_or(io::ErrorKind::ConnectionAborted),
                switches.corrupt_writes,
            )
        };
        self.started = true;
        if let Some(hook) = hook {
            hook();
        }

        if hang {
            loop {
                if cancel.load(Ordering::Relaxed) {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                thread::sleep(Duration::from_millis(5));
            }
        }
        if cancel.load(Ordering::Relaxed) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        if limit.is_some_and(|limit| self.taken >= limit) {
            return Err(kind.into());
        }

        if corrupt && self.taken == 0 && !buf.is_empty() {
            let mut changed = buf.to_vec();
            changed[0] ^= 0xff;
            self.file.write_all(&changed)?;
        } else {
            self.file.write_all(buf)?;
        }
        self.taken += buf.len() as u64;

        Ok(())
    }

    fn finish(&mut self, end: &WriteEnd, cancel: &AtomicBool) -> Finished {
        let (fail, refuse, no_fsync) = {
            let switches = self.shared.switches();

            (switches.fail_finish, switches.refuse_setstat, switches.no_fsync)
        };
        let failed = |kind: io::ErrorKind| Finished {
            meta: Err(kind.into()),
            meta_set: Ok(()),
            synced: false,
        };

        if cancel.load(Ordering::Relaxed) {
            return failed(io::ErrorKind::Interrupted);
        }
        // The probe an upload lays first is finished by every server that takes any file.
        if let Some(kind) = fail.filter(|_| !self.disk.to_string_lossy().ends_with("-probe")) {
            return failed(kind);
        }

        let meta_set = if refuse {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "the server refused to change the file",
            ))
        } else {
            let times = end.modified_s.map_or(Ok(()), |seconds| {
                self.file
                    .set_modified(UNIX_EPOCH + Duration::from_secs(u64::from(seconds)))
            });

            set_mode(&self.disk, end.mode).and(times)
        };
        let synced = end.sync && !no_fsync && self.file.sync_all().is_ok();
        if synced {
            self.shared.syncs.fetch_add(1, Ordering::SeqCst);
        }

        let meta = self
            .file
            .metadata()
            .map(|meta| describe(&meta, &self.shared.switches()));
        self.whole = meta.is_ok();

        Finished { meta, meta_set, synced }
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        if !self.whole {
            let _ = fs::remove_file(&self.disk);
        }

        self.shared.writers.fetch_sub(1, Ordering::SeqCst);
    }
}
