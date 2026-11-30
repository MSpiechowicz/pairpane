//! Tests of `remote_connect_saved` when the file of saved connections cannot be written while a password is kept or
//! dropped (Unix: a folder that is read-only). The keychain here makes it so, at the moment of its call, and lifts it again
//! when a password is removed, as a failure that passes would.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use pairpane_core::archive::Password;
use pairpane_core::model::{SavedSite, SecretKind};
use pairpane_remote::{KeychainError, MemoryPasswords, PasswordStore};

use super::fixtures::{Answers, Fixture, Kept, PASSWORD, site_of};
use super::saved::Saved;

const NOT_STORED: &str = "The password could not be saved in the system keychain; unlock it and try again.";
const REMOVED: &str = "The saved password was removed from the system keychain.";

/// The memory keychain, whose `set` (or, with `lock_on_delete`, whose `delete`) makes the settings folder read-only for what
/// follows and whose `delete` makes it writable again.
struct Flaky {
    inner: Arc<MemoryPasswords>,
    folder: PathBuf,
    lock_on_delete: bool,
}

fn mode(folder: &Path, mode: u32) {
    fs::set_permissions(folder, fs::Permissions::from_mode(mode)).expect("mode");
}

impl PasswordStore for Flaky {
    fn available(&self) -> bool {
        self.inner.available()
    }

    fn get(&self, site: &SavedSite) -> Result<Option<Password>, KeychainError> {
        self.inner.get(site)
    }

    fn set(&self, site: &SavedSite, password: &Password) -> Result<(), KeychainError> {
        self.inner.set(site, password)?;

        if !self.lock_on_delete {
            mode(&self.folder, 0o500);
        }

        Ok(())
    }

    fn delete(&self, site: &SavedSite) -> Result<(), KeychainError> {
        mode(&self.folder, 0o700);
        self.inner.delete(site)?;

        if self.lock_on_delete {
            mode(&self.folder, 0o500);
        }

        Ok(())
    }
}

/// A remembered connection to `fixture`, and the saved connections whose keychain is [`Flaky`]; `None` for a user who writes
/// to a read-only folder anyway (root), for whom there is nothing to see.
fn flaky(fixture: &Fixture, lock_on_delete: bool) -> Option<(Kept, SavedSite)> {
    let mut kept = Kept::new();
    let site = kept.add_remembered(fixture.input("Work"), "an old password");
    let folder = kept.config.path().to_owned();

    mode(&folder, 0o500);

    let root = fs::write(folder.join("probe"), b"").is_ok();

    mode(&folder, 0o700);

    if root {
        return None;
    }

    kept.saved = Saved::new(
        Some(kept.file()),
        Arc::new(Flaky {
            inner: kept.passwords.clone(),
            folder,
            lock_on_delete,
        }),
    );

    Some((kept, site))
}

#[test]
fn a_password_that_cannot_be_written_into_the_record_is_removed_and_the_record_stops_claiming_it() {
    let fixture = Fixture::new();
    let Some((kept, site)) = flaky(&fixture, false) else {
        return;
    };

    // The password that replaces the old one is in the keychain when the record cannot say so; the record said it had one.
    let done = kept.signed_in(&fixture, &site.id, PASSWORD);

    let record = kept.book().get(&site.id).expect("record");

    assert_eq!(done.note.as_deref(), Some(NOT_STORED));
    assert_eq!((site_of(&done).has_password, record.has_password), (false, false));
    assert_eq!(kept.passwords.calls(), ["set", "delete"]);
    assert_eq!(kept.passwords.stored(&site), None);
}

#[test]
fn a_password_dropped_but_not_unsaid_in_the_record_is_told_as_the_record_stands() {
    let fixture = Fixture::new();
    let Some((kept, site)) = flaky(&fixture, true) else {
        return;
    };

    let done = kept.outcome(
        &fixture,
        &site.id,
        Some((SecretKind::Password, PASSWORD)),
        false,
        Answers::new(true),
    );

    mode(kept.config.path(), 0o700);

    // The password is gone and the record, which could not be written, still says there is one: it is shown so, and the
    // next connect finds out and corrects it.
    assert_eq!(done.note.as_deref(), Some(REMOVED));
    assert!(site_of(&done).has_password);
    assert_eq!(kept.passwords.stored(&site), None);
    assert_eq!(site_of(&done), kept.book().get(&site.id).expect("record"));
}
