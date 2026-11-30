//! The writing half of the SFTP service of the test server, with the behaviour of OpenSSH's `sftp-server`: OPEN with
//! EXCL makes the file only where nothing is (a link that points nowhere counts), MKDIR fails where something is, RENAME
//! never replaces anything (a file is linked to the new name and the old one removed; a folder or a link is moved only
//! where nothing is, a link that points nowhere included), and what a server cannot do (the answer
//! to a creation or a rename that does not work is the general failure) is the general failure.

use std::fs::{self, File, FileTimes};
use std::io;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, UNIX_EPOCH};

use russh_sftp::de;
use russh_sftp::extensions::FSYNC;
use russh_sftp::protocol::{FileAttributes, Handle, Packet, SetStat, SftpHandle, Status, StatusCode, Version};

use super::Counts;
use super::files::{Files, done, refused};

/// The extension `lsetstat@openssh.com`.
const LSETSTAT: &str = "lsetstat@openssh.com";

/// A WRITE that the server has taken off the wire and not yet answered; the count of those goes down when it is answered
/// (or never, for a request that is stalled).
struct Waiting(Arc<Counts>);

impl Drop for Waiting {
    fn drop(&mut self) {
        self.0.writes_in_flight.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Gives `file` the mode and the times that `attrs` carry.
fn apply(file: &File, attrs: &FileAttributes) -> io::Result<()> {
    #[cfg(unix)]
    if let Some(mode) = attrs.permissions {
        use std::os::unix::fs::PermissionsExt;

        file.set_permissions(fs::Permissions::from_mode(mode & 0o7777))?;
    }

    if let Some(mtime) = attrs.mtime {
        let at = |seconds: u32| UNIX_EPOCH + Duration::from_secs(u64::from(seconds));
        let mut times = FileTimes::new().set_modified(at(mtime));

        if let Some(atime) = attrs.atime {
            times = times.set_accessed(at(atime));
        }

        file.set_times(times)?;
    }

    Ok(())
}

/// `path`, a file or a folder, opened so that its attributes can be set: on Windows a folder opens only with backup
/// semantics, and setting times needs the right to write attributes.
fn open_for_attributes(path: &std::path::Path) -> io::Result<File> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;

        const FILE_WRITE_ATTRIBUTES: u32 = 0x100;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;

        fs::OpenOptions::new()
            .access_mode(FILE_WRITE_ATTRIBUTES)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)
    }

    #[cfg(not(windows))]
    File::open(path)
}

/// The `fsync@openssh.com` and `lsetstat@openssh.com` requests carry a string and, for the second, attributes.
fn handle_of(data: &[u8]) -> Option<String> {
    let length = u32::from_be_bytes(data.get(..4)?.try_into().ok()?) as usize;

    Some(String::from_utf8_lossy(data.get(4..4 + length)?).into_owned())
}

impl Files {
    /// What the server says at the start: the extensions it has.
    pub(super) fn version(&self) -> Version {
        let mut version = Version::new();

        if !self.settings.no_fsync {
            version.extensions.insert(FSYNC.to_owned(), "1".to_owned());
        }

        if !self.settings.no_lsetstat {
            version.extensions.insert(LSETSTAT.to_owned(), "1".to_owned());
        }

        version
    }

    /// OPEN with `WRITE | CREATE | EXCL`, with the mode the request carries (the server's umask takes bits from it).
    pub(super) fn create(&self, id: u32, path: &str, attrs: &FileAttributes) -> Result<Handle, StatusCode> {
        let mut options = fs::OpenOptions::new();

        options.write(true).create_new(true);

        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;

            options.mode(attrs.permissions.unwrap_or(0o666) & 0o777);
        }

        #[cfg(not(unix))]
        let _ = attrs;

        // OpenSSH answers an exclusive open that met anything with the general failure; Windows itself says "access
        // denied" for a folder, which a server there passes on.
        let target = self.on_disk(path);
        if fs::symlink_metadata(&target).is_ok() {
            return Err(StatusCode::Failure);
        }

        let file = options.open(target).map_err(|error| refused(&error))?;
        let handle = self.files.add(file, &self.counts);

        Ok(Handle {
            id,
            handle: SftpHandle::from(handle.as_str()),
        })
    }

    pub(super) async fn write_at(
        &self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        data: Vec<u8>,
    ) -> Result<Status, StatusCode> {
        let _waiting = Waiting(Arc::clone(&self.counts));

        self.counts.writes.fetch_add(1, Ordering::Relaxed);

        if self.settings.stall_writes {
            while !self.counts.writes_released.load(Ordering::Acquire) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }

        if self.settings.fail_writes_from.is_some_and(|from| offset >= from) {
            return Err(StatusCode::Failure);
        }

        let key = String::from_utf8_lossy(handle.as_bytes()).into_owned();

        self.files
            .write(&key, offset, &data)
            .ok_or(StatusCode::Failure)?
            .map_err(|_| StatusCode::Failure)?;

        Ok(done(id))
    }

    /// FSETSTAT.
    pub(super) fn set_open(&self, id: u32, handle: &SftpHandle, attrs: &FileAttributes) -> Result<Status, StatusCode> {
        self.may_set()?;

        let key = String::from_utf8_lossy(handle.as_bytes()).into_owned();

        self.files
            .with(&key, |file| apply(file, attrs))
            .ok_or(StatusCode::Failure)?
            .map_err(|error| refused(&error))?;

        Ok(done(id))
    }

    /// SETSTAT: what is at the path, or what a link there leads to, gets the attributes (as `chmod` and `utimes` do).
    pub(super) fn set_path(&self, id: u32, path: &str, attrs: &FileAttributes) -> Result<Status, StatusCode> {
        self.may_set()?;

        let file = open_for_attributes(&self.on_disk(path)).map_err(|error| refused(&error))?;

        apply(&file, attrs).map_err(|error| refused(&error))?;

        Ok(done(id))
    }

    /// `lsetstat@openssh.com`: as SETSTAT, but a link in the place of the path is not followed (OpenSSH on Linux cannot set
    /// the mode of a link, and answers with the general failure).
    fn set_path_itself(&self, id: u32, data: Vec<u8>) -> Result<Status, StatusCode> {
        // A SETSTAT has the same fields after its request id.
        let mut request = 0u32.to_be_bytes().to_vec();

        request.extend(data);

        let SetStat { path, attrs, .. } =
            de::from_bytes::<SetStat>(&mut request.into()).map_err(|_| StatusCode::BadMessage)?;
        let is_link = fs::symlink_metadata(self.on_disk(&path)).is_ok_and(|metadata| metadata.is_symlink());

        if is_link {
            return Err(StatusCode::Failure);
        }

        self.set_path(id, &path, &attrs)
    }

    fn may_set(&self) -> Result<(), StatusCode> {
        if self.settings.refuse_setstat {
            return Err(StatusCode::PermissionDenied);
        }

        Ok(())
    }

    /// MKDIR, with the mode of the request.
    pub(super) fn make_dir(&self, id: u32, path: &str, attrs: &FileAttributes) -> Result<Status, StatusCode> {
        #[cfg_attr(not(unix), allow(unused_mut, reason = "the mode is set on Unix only"))]
        let mut builder = fs::DirBuilder::new();

        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;

            builder.mode(attrs.permissions.unwrap_or(0o777) & 0o777);
        }

        #[cfg(not(unix))]
        let _ = attrs;

        builder.create(self.on_disk(path)).map_err(|error| refused(&error))?;

        Ok(done(id))
    }

    /// RENAME, as OpenSSH's `sftp-server` does it: a regular file is linked to its new name and then unlinked, so that a
    /// name that is taken stays what it is; anything else (a folder, a link) is looked at by `lstat` at the new name first
    /// and moved only where nothing is (a link that points nowhere counts), because a `link` call would follow a link on
    /// some systems. With `replacing_rename`, what is at the new name is replaced.
    pub(super) fn rename(&self, id: u32, from: &str, to: &str) -> Result<Status, StatusCode> {
        let (from, to) = (self.on_disk(from), self.on_disk(to));
        let moved = if self.settings.replacing_rename {
            fs::rename(&from, &to)
        } else {
            match fs::symlink_metadata(&from) {
                Err(error) => Err(error),
                Ok(metadata) if metadata.is_file() => fs::hard_link(&from, &to).and_then(|()| fs::remove_file(&from)),
                Ok(_) if fs::symlink_metadata(&to).is_ok() => Err(io::ErrorKind::AlreadyExists.into()),
                Ok(_) => fs::rename(&from, &to),
            }
        };

        moved.map_err(|error| refused(&error))?;

        Ok(done(id))
    }

    /// EXTENDED: `fsync@openssh.com` and `lsetstat@openssh.com`, where the settings say the server has them.
    pub(super) fn extension(&self, id: u32, request: &str, data: Vec<u8>) -> Result<Packet, StatusCode> {
        match request {
            FSYNC if !self.settings.no_fsync => {
                self.counts.fsyncs.fetch_add(1, Ordering::Relaxed);

                let key = handle_of(&data).ok_or(StatusCode::BadMessage)?;

                self.files
                    .with(&key, |file| file.sync_all())
                    .ok_or(StatusCode::Failure)?
                    .map_err(|_| StatusCode::Failure)?;

                Ok(done(id).into())
            }
            LSETSTAT if !self.settings.no_lsetstat => Ok(self.set_path_itself(id, data)?.into()),
            _ => Err(StatusCode::OpUnsupported),
        }
    }
}
