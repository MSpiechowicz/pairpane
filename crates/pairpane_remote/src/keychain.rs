//! Passwords in the system keychain: the [`PasswordStore`] the app keeps the passwords of saved connections in, and the
//! one that talks to the system, [`KeychainPasswords`] (Keychain Services, the Windows Credential Manager or the Secret
//! Service).
//!
//! An entry is of a connection (its id) and of the server the record leads to when it is made (host, port and user, in the
//! account; see [`server_binding`]): an entry is found only for the record that has the same, so a record rewritten to lead
//! elsewhere (by hand, in its file) is given no password. A crash between the keychain and the file may leave an entry no
//! record points to; it is never used for another server, and forgetting the connection removes it.
//!
//! A password is kept for SFTP and FTPS connections only. A plain FTP connection has none: its password would cross the
//! network in the clear, so it is never read from or written to the keychain (a store gives none, and refuses to keep one).
//!
//! The calls block, and may wait for the user to unlock the keychain: they are made from the app's own threads, never
//! from an async task. A keychain error can hold the secret itself (a password that is not UTF-8) or text of the
//! platform, so none is ever formatted or logged: it is turned into a [`KeychainError`] at once.

use std::fmt;

use pairpane_core::archive::Password;
use pairpane_core::model::{RemoteProtocol, SavedSite, server_binding};

use crate::saved_check::valid_site_id;

/// The service the passwords are kept under: the name of the app, the same as the key of this device (`pairpane_link`).
/// The account is `sftp-password-<id>-<binding>` (`ftps-password-` for FTPS), the id of the connection and [`server_binding`]
/// of its server.
pub const KEYCHAIN_SERVICE: &str = "com.mspiechowicz.pairpane";

/// Why the keychain could not be used. Nothing of the platform's own error is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeychainError {
    /// There is no keychain on this system (no Secret Service to talk to, say).
    Unavailable,
    /// The keychain is there and did not do it: locked, denied, or in trouble. It may pass.
    Failed,
}

impl KeychainError {
    fn label(self) -> &'static str {
        match self {
            Self::Unavailable => "unavailable",
            Self::Failed => "failed",
        }
    }
}

impl fmt::Display for KeychainError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(match self {
            Self::Unavailable => "There is no system keychain.",
            Self::Failed => "The system keychain could not be used.",
        })
    }
}

impl std::error::Error for KeychainError {}

/// Where the passwords of saved connections are kept, one for each connection and server (the `id`, host, port and user
/// of the record given; nothing else of it is used). Every call blocks.
pub trait PasswordStore: Send + Sync {
    /// Whether there is a keychain to keep passwords in.
    fn available(&self) -> bool;

    /// The password kept for the connection at that server, or `None` when there is none.
    fn get(&self, site: &SavedSite) -> Result<Option<Password>, KeychainError>;

    /// Keeps `password` for the connection, in place of one that is kept.
    fn set(&self, site: &SavedSite, password: &Password) -> Result<(), KeychainError>;

    /// Removes the password kept for the connection; none kept is not an error.
    fn delete(&self, site: &SavedSite) -> Result<(), KeychainError>;
}

/// The name of the keychain entry of a connection: the protocol, its id and the binding of the server it leads to now (see
/// [`server_binding`]), so that the password saved for one server is not found for a record that leads to another. `None`
/// for plain FTP, which has no entry.
pub(crate) fn account(site: &SavedSite) -> Option<String> {
    let kind = match site.protocol {
        RemoteProtocol::Sftp => "sftp",
        RemoteProtocol::Ftps => "ftps",
        RemoteProtocol::Ftp => return None,
    };

    Some(format!("{kind}-password-{}-{}", site.id, server_binding(site)))
}

/// The system's keychain, under [`KEYCHAIN_SERVICE`] and the account `sftp-password-<id>-<binding>` (`ftps-password-...` for
/// FTPS); plain FTP has no account and the keychain is not asked.
#[derive(Debug, Default, Clone, Copy)]
pub struct KeychainPasswords;

impl KeychainPasswords {
    /// The entry of the connection, or `None` for one that has none (plain FTP).
    fn entry(site: &SavedSite) -> Result<Option<keyring::Entry>, KeychainError> {
        let Some(account) = account(site) else {
            return Ok(None);
        };

        if !valid_site_id(&site.id) {
            return Err(KeychainError::Failed);
        }

        keyring::Entry::new(KEYCHAIN_SERVICE, &account)
            .map(Some)
            .map_err(mapped)
    }
}

impl PasswordStore for KeychainPasswords {
    fn available(&self) -> bool {
        keyring::Entry::store_status().is_ok()
    }

    fn get(&self, site: &SavedSite) -> Result<Option<Password>, KeychainError> {
        let Some(entry) = Self::entry(site)? else {
            return Ok(None);
        };

        match entry.get_password() {
            Ok(text) => Ok(Some(Password::new(text))),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(mapped(error)),
        }
    }

    fn set(&self, site: &SavedSite, password: &Password) -> Result<(), KeychainError> {
        let Some(entry) = Self::entry(site)? else {
            return Err(KeychainError::Failed);
        };

        entry.set_password(password.as_str()).map_err(mapped)
    }

    fn delete(&self, site: &SavedSite) -> Result<(), KeychainError> {
        let Some(entry) = Self::entry(site)? else {
            return Ok(());
        };

        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => Err(mapped(error)),
        }
    }
}

/// What a keychain error comes to: only the lack of a keychain (`NoDefaultStore`: no Secret Service to talk to) is told
/// apart, and a keychain that is there but locked, denied or slow is a failure that may pass. The error is consumed and
/// never formatted: `BadEncoding` holds the secret's bytes, the others the platform's own words.
pub(crate) fn keychain_error(error: keyring::Error) -> KeychainError {
    match error {
        keyring::Error::NoDefaultStore => KeychainError::Unavailable,
        _ => KeychainError::Failed,
    }
}

/// [`keychain_error`], and a note in the log that says which of the two it was and nothing else.
fn mapped(error: keyring::Error) -> KeychainError {
    let error = keychain_error(error);

    tracing::warn!(error = error.label(), "the system keychain could not be used");

    error
}

#[cfg(any(test, feature = "test-server"))]
pub use self::memory::{MemoryMode, MemoryPasswords};

/// A store in memory for tests: no keychain is touched, and every call is written down.
#[cfg(any(test, feature = "test-server"))]
mod memory {
    use std::collections::HashMap;
    use std::sync::{Mutex, MutexGuard};

    use pairpane_core::archive::Password;
    use pairpane_core::model::SavedSite;

    use super::{KeychainError, PasswordStore, account};

    /// How a [`MemoryPasswords`] behaves.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum MemoryMode {
        /// Keeps and gives passwords.
        Working,
        /// Is a system without a keychain: `available` says no and every call is [`KeychainError::Unavailable`].
        Unavailable,
        /// Is a keychain that is locked: `available` says yes and every call is [`KeychainError::Failed`].
        Failing,
    }

    struct State {
        mode: MemoryMode,
        passwords: HashMap<String, Password>,
        calls: Vec<&'static str>,
    }

    /// A [`PasswordStore`] that keeps its passwords in memory, under the same accounts the keychain is given.
    pub struct MemoryPasswords {
        state: Mutex<State>,
    }

    impl Default for MemoryPasswords {
        fn default() -> Self {
            Self::new()
        }
    }

    impl MemoryPasswords {
        pub fn new() -> Self {
            Self {
                state: Mutex::new(State {
                    mode: MemoryMode::Working,
                    passwords: HashMap::new(),
                    calls: Vec::new(),
                }),
            }
        }

        pub fn set_mode(&self, mode: MemoryMode) {
            self.state().mode = mode;
        }

        /// The password kept for the connection at that server, as text; not a call. None for plain FTP.
        pub fn stored(&self, site: &SavedSite) -> Option<String> {
            self.state()
                .passwords
                .get(&account(site)?)
                .map(|password| password.as_str().to_owned())
        }

        /// Keeps a password as if it had been saved earlier; not a call. Nothing is kept for plain FTP.
        pub fn seed(&self, site: &SavedSite, text: &str) {
            if let Some(account) = account(site) {
                self.state().passwords.insert(account, Password::new(text.to_owned()));
            }
        }

        /// What was called so far, in order: `"get"`, `"set"` and `"delete"` (`available` is not written down).
        pub fn calls(&self) -> Vec<&'static str> {
            self.state().calls.clone()
        }

        fn state(&self) -> MutexGuard<'_, State> {
            self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
        }

        /// Writes the call down, and fails it when the mode says so.
        fn call(&self, name: &'static str) -> Result<MutexGuard<'_, State>, KeychainError> {
            let mut state = self.state();

            state.calls.push(name);

            match state.mode {
                MemoryMode::Working => Ok(state),
                MemoryMode::Unavailable => Err(KeychainError::Unavailable),
                MemoryMode::Failing => Err(KeychainError::Failed),
            }
        }
    }

    impl PasswordStore for MemoryPasswords {
        fn available(&self) -> bool {
            self.state().mode != MemoryMode::Unavailable
        }

        fn get(&self, site: &SavedSite) -> Result<Option<Password>, KeychainError> {
            let Some(account) = account(site) else {
                self.state().calls.push("get");

                return Ok(None);
            };

            Ok(self.call("get")?.passwords.get(&account).cloned())
        }

        fn set(&self, site: &SavedSite, password: &Password) -> Result<(), KeychainError> {
            let Some(account) = account(site) else {
                self.state().calls.push("set");

                return Err(KeychainError::Failed);
            };

            self.call("set")?.passwords.insert(account, password.clone());

            Ok(())
        }

        fn delete(&self, site: &SavedSite) -> Result<(), KeychainError> {
            let Some(account) = account(site) else {
                self.state().calls.push("delete");

                return Ok(());
            };

            self.call("delete")?.passwords.remove(&account);

            Ok(())
        }
    }
}
