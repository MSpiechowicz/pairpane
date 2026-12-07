//! Which files the system itself put on this machine, as against files the user (or a program running as the user) can
//! change. An application that is only the system's can be started without asking the user: nothing this user's rights can
//! write decided what it is or what it runs.

use std::path::{Path, PathBuf};

/// The folders a program of a desktop entry is looked for in when it is a bare name: only these, never the user's `PATH`
/// (which a user-writable folder can come first in).
pub const SYSTEM_BIN_DIRS: &[&str] = &[
    "/usr/bin",
    "/bin",
    "/usr/sbin",
    "/usr/local/bin",
    "/var/lib/flatpak/exports/bin",
    "/snap/bin",
];

/// What decides whether a file is the system's.
pub trait Trust: Send + Sync {
    /// Whether the file at `path` (a link is followed) and every folder above it are the system's: owned by root, not
    /// writable by the group or by others, and not in the user's home folder.
    fn is_system(&self, path: &Path) -> bool;

    /// The folders a bare program name is looked for in, in order.
    fn bin_dirs(&self) -> Vec<PathBuf> {
        SYSTEM_BIN_DIRS.iter().map(PathBuf::from).collect()
    }
}

/// The ownership of this machine's files, as the file system says.
#[derive(Debug, Clone, Default)]
pub struct SystemTrust {
    #[cfg_attr(not(unix), allow(dead_code, reason = "nothing is the system's off Unix"))]
    home: Option<PathBuf>,
}

impl SystemTrust {
    pub fn new() -> Self {
        Self {
            home: std::env::home_dir(),
        }
    }
}

/// Whether a file or folder of owner `uid` and permission bits `mode` is closed to everyone but root.
pub fn closed_to_all_but_root(uid: u32, mode: u32) -> bool {
    uid == 0 && mode & 0o022 == 0
}

#[cfg(unix)]
impl Trust for SystemTrust {
    fn is_system(&self, path: &Path) -> bool {
        use std::fs;
        use std::os::unix::fs::MetadataExt;

        // A part of the path that is a link must be root's too (a link in a folder only root writes is no way in, but one the
        // user made is), and a folder or file must be closed to all but root.
        let closed = |path: &Path| {
            path.ancestors().all(|part| {
                let link = fs::symlink_metadata(part)
                    .ok()
                    .filter(|meta| meta.file_type().is_symlink());
                if let Some(link) = link
                    && link.uid() != 0
                {
                    return false;
                }

                fs::metadata(part).is_ok_and(|meta| closed_to_all_but_root(meta.uid(), meta.mode()))
            })
        };

        if !path.is_absolute() {
            return false;
        }

        let Ok(real) = fs::canonicalize(path) else {
            return false;
        };
        let in_home = self
            .home
            .as_ref()
            .is_some_and(|home| real.starts_with(home) || path.starts_with(home));

        // Both where the path goes through and where it ends up: a link in a folder root owns to a file the user owns is not
        // the system's.
        !in_home && closed(path) && closed(&real)
    }
}

#[cfg(not(unix))]
impl Trust for SystemTrust {
    fn is_system(&self, _path: &Path) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_root_owns_and_nobody_else_can_write_is_closed() {
        assert!(closed_to_all_but_root(0, 0o755));
        assert!(closed_to_all_but_root(0, 0o644));
        assert!(closed_to_all_but_root(0, 0o100755));

        assert!(!closed_to_all_but_root(1000, 0o755), "owned by a user");
        assert!(!closed_to_all_but_root(0, 0o775), "group can write");
        assert!(!closed_to_all_but_root(0, 0o757), "others can write");
        assert!(!closed_to_all_but_root(0, 0o1777), "a shared folder");
    }

    #[cfg(unix)]
    #[test]
    fn a_file_this_user_made_and_a_relative_path_are_not_the_systems() {
        let folder = tempfile::tempdir().expect("folder");
        let file = folder.path().join("a.desktop");
        std::fs::write(&file, "x").expect("write");
        let trust = SystemTrust::new();

        assert!(!trust.is_system(&file));
        assert!(!trust.is_system(Path::new("a.desktop")));
        assert!(!trust.is_system(&folder.path().join("missing")));
    }
}
