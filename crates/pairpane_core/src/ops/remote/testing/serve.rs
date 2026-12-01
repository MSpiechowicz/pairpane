//! The server of the tests: what it answers (browsing, reading, and for an upload making files, renaming, making folders).

use std::fs::{self, File};
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, UNIX_EPOCH};

use crate::model::SiteId;
use crate::vfs::{RemoteEntry, RemoteFs, RemoteKind, RemoteMeta, RemotePath, RemoteReader, RemoteWriter};

use super::super::super::testing::set_times;
use super::super::words::{MOVE_NEEDS_EXACT, MOVE_NEEDS_SECURE};
use super::Fake;
use super::reader::Reader;
use super::writer::{Writer, make_folder, open_new, set_mode};

impl RemoteFs for Fake {
    fn site(&self) -> SiteId {
        SiteId(41)
    }

    fn label(&self) -> &str {
        "tester@fake"
    }

    fn can_move(&self) -> bool {
        !self.shared.switches().copy_only
    }

    fn creates_private(&self) -> bool {
        !self.shared.switches().open_files
    }

    fn can_set_mode(&self) -> Option<bool> {
        self.shared.switches().mode_known_unsettable.then_some(false)
    }

    fn move_refusal(&self) -> &'static str {
        if self.shared.switches().unencrypted {
            MOVE_NEEDS_SECURE
        } else {
            MOVE_NEEDS_EXACT
        }
    }

    fn read_dir(&self, dir: &RemotePath, cancel: &AtomicBool) -> io::Result<Vec<RemoteEntry>> {
        self.shared.looks.fetch_add(1, Ordering::SeqCst);
        let listing = self.shared.listings.fetch_add(1, Ordering::SeqCst) + 1;
        let hook = {
            let mut switches = self.shared.switches();

            match &switches.at_listing {
                Some((number, _)) if *number == listing => switches.at_listing.take(),
                _ => None,
            }
        };

        if let Some((_, hook)) = hook {
            hook();
        }
        if cancel.load(Ordering::Relaxed) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        if self
            .shared
            .switches()
            .fail_listings_from
            .is_some_and(|from| listing >= from)
        {
            return Err(io::Error::other("the server could not list the folder"));
        }

        let mut entries = Vec::new();
        for entry in fs::read_dir(self.on_disk(dir))? {
            let entry = entry?;

            let mut meta = self.describe(&fs::symlink_metadata(entry.path())?);

            if meta.kind == RemoteKind::File && self.shared.switches().files_as_other {
                meta.kind = RemoteKind::Other;
            }

            entries.push(RemoteEntry {
                name: entry.file_name().to_string_lossy().into_owned(),
                meta,
            });
        }

        for (name, kind) in &self.shared.switches().extra_entries {
            let meta = RemoteMeta {
                kind: *kind,
                size: 1,
                modified_ms: Some(0),
                mode: Some(0o644),
            };

            entries.push(RemoteEntry {
                name: name.clone(),
                meta,
            });
        }

        Ok(entries)
    }

    fn stat(&self, path: &RemotePath) -> io::Result<Option<RemoteMeta>> {
        self.seen(fs::metadata(self.on_disk(path)))
    }

    fn read_link(&self, path: &RemotePath) -> io::Result<String> {
        self.shared.looks.fetch_add(1, Ordering::SeqCst);

        if self.shared.switches().no_read_link {
            return Err(io::ErrorKind::Unsupported.into());
        }

        Ok(fs::read_link(self.on_disk(path))?.to_string_lossy().into_owned())
    }

    fn lstat(&self, path: &RemotePath) -> io::Result<Option<RemoteMeta>> {
        self.shared.looks.fetch_add(1, Ordering::SeqCst);
        let number = self.shared.lstats.fetch_add(1, Ordering::SeqCst) + 1;

        if self
            .shared
            .switches()
            .fail_lstats_from
            .is_some_and(|from| number >= from)
        {
            return Err(io::Error::other("the server could not look at it"));
        }

        if path.as_str().ends_with("-probe") && self.shared.switches().probe_unsupported {
            return Err(io::ErrorKind::Unsupported.into());
        }

        let seen = self.look(path);
        let hook = {
            let mut switches = self.shared.switches();

            match &switches.after_lstat {
                Some((named, _)) if named == path.as_str() => switches.after_lstat.take(),
                _ => None,
            }
        };

        if let Some((_, hook)) = hook {
            hook();
        }

        seen
    }

    /// Asked in parts at once, as a server that has several requests in flight answers a way of folders.
    fn lstat_many(&self, paths: &[RemotePath], cancel: &AtomicBool) -> Vec<io::Result<Option<RemoteMeta>>> {
        self.shared.looks.fetch_add(1, Ordering::SeqCst);

        let parts = thread::available_parallelism().map_or(1, usize::from).min(8);
        let each = paths.len().div_ceil(parts).max(32);

        thread::scope(|scope| {
            let asked: Vec<_> = paths
                .chunks(each)
                .map(|part| {
                    scope.spawn(|| {
                        part.iter()
                            .map(|path| {
                                if cancel.load(Ordering::Relaxed) {
                                    return Err(io::ErrorKind::Interrupted.into());
                                }

                                self.look(path)
                            })
                            .collect::<Vec<_>>()
                    })
                })
                .collect();

            asked
                .into_iter()
                .flat_map(|part| part.join().expect("a thread of the server"))
                .collect()
        })
    }

    fn realpath(&self, path: &RemotePath) -> io::Result<RemotePath> {
        self.shared.looks.fetch_add(1, Ordering::SeqCst);

        // A server that does not tell cases apart gives a name back as it was asked (the one the test wrote).
        let (unsupported, lexical) = {
            let switches = self.shared.switches();

            (
                switches.no_realpath,
                switches.lexical_realpath || switches.case_insensitive,
            )
        };

        if unsupported {
            return Err(io::ErrorKind::Unsupported.into());
        }

        let resolved = if lexical { Ok(path.clone()) } else { self.resolved(path) };
        let hook = {
            let mut switches = self.shared.switches();

            match &switches.after_realpath {
                Some((folder, _)) if folder == path.as_str() => switches.after_realpath.take(),
                _ => None,
            }
        };

        if let Some((_, hook)) = hook {
            hook();
        }

        resolved
    }

    fn open_read(&self, path: &RemotePath) -> io::Result<Box<dyn RemoteReader>> {
        if let Some(Some(kind)) = self.shared.switches().open_errors.pop_front() {
            return Err(kind.into());
        }

        let disk = self.on_disk(path);
        let file = File::open(&disk)?;
        self.shared.handles.fetch_add(1, Ordering::SeqCst);

        Ok(Box::new(Reader::new(file, disk, Arc::clone(&self.shared))))
    }

    fn remove_file(&self, path: &RemotePath) -> io::Result<()> {
        self.begin_removal(false)?;

        let removed = fs::remove_file(self.on_disk(path));
        let hook = self.shared.switches().after_remove.take();

        if let Some(hook) = hook {
            hook();
        }

        removed
    }

    fn remove_dir(&self, path: &RemotePath) -> io::Result<()> {
        self.begin_removal(true)?;

        fs::remove_dir(self.on_disk(path))
    }

    fn create_new(&self, path: &RemotePath, mode: u32) -> io::Result<Box<dyn RemoteWriter>> {
        if let Some(Some(kind)) = self.shared.switches().create_errors.pop_front() {
            return Err(kind.into());
        }

        let disk = self.on_disk(path);
        let lost = {
            let mut switches = self.shared.switches();

            match switches.lose_creation {
                Some((ending, kind)) if path.as_str().ends_with(ending) => {
                    switches.lose_creation = None;

                    Some(kind)
                }
                _ => None,
            }
        };
        let open = self.shared.switches().open_files;
        let file = open_new(&disk, if open { 0o666 } else { mode })?;

        // The file is made, and the caller is told it was not.
        if let Some(kind) = lost {
            return Err(kind.into());
        }

        self.shared.writers.fetch_add(1, Ordering::SeqCst);

        Ok(Box::new(Writer::new(file, disk, Arc::clone(&self.shared))))
    }

    fn rename(&self, from: &RemotePath, to: &RemotePath) -> io::Result<()> {
        let number = self.shared.renames.fetch_add(1, Ordering::SeqCst) + 1;
        let (before, error, replacing) = {
            let mut switches = self.shared.switches();
            let before = match &switches.at_rename {
                Some((wanted, _)) if *wanted == number => switches.at_rename.take(),
                _ => None,
            };

            (
                before,
                switches.rename_errors.pop_front().flatten(),
                switches.replacing_rename,
            )
        };

        if let Some((_, hook)) = before {
            hook();
        }
        if let Some(kind) = error {
            return Err(kind.into());
        }

        let (from, to) = (self.on_disk(from), self.on_disk(to));
        if replacing {
            fs::rename(&from, &to)?;
        } else if fs::symlink_metadata(&from)?.is_file() {
            // As a server does that refuses to replace: the new name is made first, and fails when anything is there.
            fs::hard_link(&from, &to)?;
            fs::remove_file(&from)?;
        } else {
            // A folder or a link cannot be linked to a new name (and on macOS `link` follows a link): look at the new name
            // first, as OpenSSH does, and refuse whatever is there, a link that leads nowhere included.
            if fs::symlink_metadata(&to).is_ok() {
                return Err(io::ErrorKind::AlreadyExists.into());
            }

            fs::rename(&from, &to)?;
        }

        let (after, lost) = {
            let mut switches = self.shared.switches();
            let lost = match switches.lose_rename {
                Some((wanted, kind)) if wanted == number => switches.lose_rename.take().map(|_| kind),
                _ => None,
            };

            (switches.after_rename.take(), lost)
        };
        if let Some(hook) = after {
            hook();
        }

        // The rename was made, and the caller is told it was not.
        lost.map_or(Ok(()), |kind| Err(kind.into()))
    }

    fn make_dir(&self, path: &RemotePath, mode: u32) -> io::Result<()> {
        self.shared.mkdirs.fetch_add(1, Ordering::SeqCst);

        if let Some(kind) = self.shared.switches().fail_make_dir {
            return Err(kind.into());
        }

        make_folder(&self.on_disk(path), mode)
    }

    fn set_folder_meta(&self, path: &RemotePath, mode: u32, modified_s: Option<u32>) -> io::Result<()> {
        if self.shared.switches().refuse_folder_meta {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "the server refused to change the folder",
            ));
        }

        let disk = self.on_disk(path);
        if !fs::symlink_metadata(&disk)?.is_dir() {
            return Err(io::Error::other("it is not a folder"));
        }

        if let Some(seconds) = modified_s {
            set_times(&disk, UNIX_EPOCH + Duration::from_secs(u64::from(seconds)));
        }
        set_mode(&disk, mode)
    }

    fn discard_file(&self, path: &RemotePath) -> io::Result<()> {
        let disk = self.on_disk(path);

        // As an SFTP server's is: the call returns, and the file is gone a moment after.
        if self.shared.switches().slow_discard {
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(300));
                let _ = fs::remove_file(disk);
            });

            return Ok(());
        }

        fs::remove_file(disk)
    }
}

impl Fake {
    /// Where `path` is, with every link followed.
    fn resolved(&self, path: &RemotePath) -> io::Result<RemotePath> {
        let top = fs::canonicalize(&self.root)?;
        let found = fs::canonicalize(self.on_disk(path))?;
        let inside = found
            .strip_prefix(&top)
            .map_err(|_| io::Error::other("the path leads out of the server"))?;

        inside.components().try_fold(RemotePath::root(), |resolved, name| {
            resolved.join(&name.as_os_str().to_string_lossy())
        })
    }
}
