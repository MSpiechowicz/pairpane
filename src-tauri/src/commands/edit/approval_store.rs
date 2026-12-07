//! The programs the user allowed, kept in `approved-programs.json` of the config folder so that each is asked about once,
//! ever.
//!
//! The file is one the page could be made to plant, or a person (or a program) with the user's rights could edit, and
//! what it names is run, so each entry carries an HMAC-SHA256 tag over the program and its arguments, made with a random
//! 32-byte key that is kept in the system keychain (the service of the saved connections' passwords, the account
//! [`KEY_ACCOUNT`]) and made when the first program is allowed. An entry whose tag does not hold is dropped: the program
//! or an argument was changed, the entry was made by hand, or it was made with another key. Without a keychain
//! nothing is read or kept, and each program is asked about once in a run, as before.

use std::collections::HashSet;
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Read};
use std::path::PathBuf;
use std::sync::Arc;

use hmac::{Hmac, KeyInit, Mac};
use pairpane_core::atomic::write_atomic_no_follow;
use pairpane_core::view::refusal;
use serde::{Deserialize, Serialize};
use sha2_11::Sha256;

/// The name of the file in the config folder.
pub(super) const APPROVED_FILE: &str = "approved-programs.json";

/// The biggest file read or written, in bytes; a bigger one is ignored.
const MAX_FILE: u64 = 64 * 1024;

/// The most programs kept; more are asked about once in a run.
const MAX_ENTRIES: usize = 256;

const KEY_LEN: usize = 32;

/// The start of every signed text, so a tag made for this file is for nothing else.
const CONTEXT: &[u8] = b"pairpane approved program v1";

/// A program and its argument template, as they stand in the settings (`{file}` included), and the identity of the program's
/// file when it is not the system's (see `launch`): what is allowed is that program, those arguments and that file.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct Pair {
    pub program: String,
    pub args: Vec<String>,
    /// Empty for a program of the system, which no one but root can change.
    pub identity: String,
}

type Key = [u8; KEY_LEN];

/// The keychain could not be used. Nothing of the platform's own error is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum KeyUnavailable {
    /// There is none on this system.
    NoKeychain,
    /// It is there and did not do it: locked, denied or in trouble. It may pass.
    Failed,
}

/// Where the key of the tags is kept.
pub(super) trait KeyStore: Send + Sync {
    /// The key, or `None` when none was made yet.
    fn get(&self) -> Result<Option<Key>, KeyUnavailable>;

    fn set(&self, key: &Key) -> Result<(), KeyUnavailable>;
}

/// The key in the system keychain (not built for the tests, which never touch the user's).
#[cfg(not(test))]
mod keychain {
    use super::{Key, KeyStore, KeyUnavailable};

    /// The account of the key in the keychain, next to `link-device-key` and the saved connections'.
    const KEY_ACCOUNT: &str = "approved-programs-key";

    pub(super) struct KeychainKey;

    impl KeychainKey {
        fn entry() -> Result<keyring::Entry, KeyUnavailable> {
            keyring::Entry::new(pairpane_remote::KEYCHAIN_SERVICE, KEY_ACCOUNT).map_err(unavailable)
        }
    }

    impl KeyStore for KeychainKey {
        fn get(&self) -> Result<Option<Key>, KeyUnavailable> {
            match Self::entry()?.get_secret() {
                // A secret of another length is no key of ours: it is made anew when something is allowed.
                Ok(bytes) => Ok(Key::try_from(bytes.as_slice()).ok()),
                Err(keyring::Error::NoEntry) => Ok(None),
                Err(error) => Err(unavailable(error)),
            }
        }

        fn set(&self, key: &Key) -> Result<(), KeyUnavailable> {
            Self::entry()?.set_secret(key).map_err(unavailable)
        }
    }

    /// A keychain error is never formatted (it can hold platform text): only that it happened is logged.
    fn unavailable(error: keyring::Error) -> KeyUnavailable {
        tracing::debug!("the system keychain cannot be used for the allowed programs");

        match error {
            keyring::Error::NoDefaultStore => KeyUnavailable::NoKeychain,
            _ => KeyUnavailable::Failed,
        }
    }
}

fn locked() -> io::Error {
    refusal(
        io::ErrorKind::PermissionDenied,
        "unlock the keychain to forget the allowed programs",
    )
}

/// What was read of the file.
pub(super) enum Loaded {
    /// The programs whose tags hold (none for a file that is missing, too big, not ours or all forged).
    Entries(HashSet<Pair>),
    /// The file is there but the keychain cannot say whether its entries are good.
    Unavailable,
}

#[derive(Serialize, Deserialize)]
struct Entries {
    version: u32,
    entries: Vec<Entry>,
}

#[derive(Serialize, Deserialize)]
struct Entry {
    program: String,
    args: Vec<String>,
    /// The identity of the program's file, when it is not the system's.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    identity: String,
    /// The tag, in hexadecimal.
    tag: String,
}

/// The file of the allowed programs and the keychain its tags are made with.
pub(super) struct Store {
    file: PathBuf,
    keys: Arc<dyn KeyStore>,
}

impl Store {
    pub(super) fn new(file: PathBuf, keys: Arc<dyn KeyStore>) -> Self {
        Self { file, keys }
    }

    /// The allowed programs of the file whose tags hold. The keychain is not touched when there is no file.
    pub(super) fn load(&self) -> Loaded {
        let entries = self.read().unwrap_or_default();
        if entries.is_empty() {
            return Loaded::Entries(HashSet::new());
        }

        let key = match self.keys.get() {
            Ok(Some(key)) => key,
            Ok(None) => return Loaded::Entries(HashSet::new()),
            Err(_) => return Loaded::Unavailable,
        };

        let mut kept = HashSet::new();
        for entry in entries {
            if holds(&key, &entry) {
                kept.insert(Pair {
                    program: entry.program,
                    args: entry.args,
                    identity: entry.identity,
                });
            } else {
                tracing::debug!("an allowed program of the file has a tag that does not hold; dropped");
            }
        }

        Loaded::Entries(kept)
    }

    /// Writes `allowed` with their tags, the key being made when there is none. Nothing is written without a keychain, for
    /// more than [`MAX_ENTRIES`] programs, or when the file would be bigger than [`MAX_FILE`] (they are asked about once in
    /// a run then): what cannot be kept is no error.
    pub(super) fn save(&self, allowed: &HashSet<Pair>) {
        if allowed.len() > MAX_ENTRIES {
            return;
        }

        let Some(key) = self.key() else {
            return;
        };

        let mut entries: Vec<Entry> = allowed
            .iter()
            .map(|pair| Entry {
                program: pair.program.clone(),
                args: pair.args.clone(),
                identity: pair.identity.clone(),
                tag: tag(&key, pair),
            })
            .collect();
        entries.sort_by(|a, b| (&a.program, &a.args, &a.identity).cmp(&(&b.program, &b.args, &b.identity)));

        let Ok(bytes) = serde_json::to_vec_pretty(&Entries { version: 1, entries }) else {
            return;
        };

        if bytes.len() as u64 > MAX_FILE {
            return;
        }

        if let Err(error) = write_atomic_no_follow(&self.file, &bytes, |_| Ok(())) {
            tracing::debug!(%error, "the allowed programs cannot be saved");
        }
    }

    /// Whether what is allowed can be kept: the keychain can be used (to make the key or to read it).
    pub(super) fn can_keep(&self) -> bool {
        self.keys.get().is_ok()
    }

    /// Changes the key and then removes the file; a file that is not there is done. The key goes first, so that the old
    /// bytes of the file, put back from a copy, no longer verify. With no keychain there is no key to change (and nothing
    /// that could verify).
    pub(super) fn forget(&self) -> io::Result<()> {
        match self.keys.get() {
            Ok(Some(_)) => {
                let mut key = [0; KEY_LEN];
                getrandom::fill(&mut key).map_err(|_| io::Error::other("no random numbers are available"))?;
                self.keys.set(&key).map_err(|_| locked())?;
            }
            // Nothing to change: no key was made, or there is no keychain that could hold one.
            Ok(None) | Err(KeyUnavailable::NoKeychain) => {}
            // The key may be there, in a keychain that is locked: the file is not removed while its old bytes could still verify.
            Err(KeyUnavailable::Failed) => return Err(locked()),
        }

        match fs::remove_file(&self.file) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    /// The key, made and kept when there is none; `None` when the keychain cannot be used.
    fn key(&self) -> Option<Key> {
        match self.keys.get() {
            Ok(Some(key)) => Some(key),
            Ok(None) => {
                let mut key = [0; KEY_LEN];
                getrandom::fill(&mut key).ok()?;
                self.keys.set(&key).ok()?;

                Some(key)
            }
            Err(_) => None,
        }
    }

    /// The entries of the file, or `None` for one that is missing, is not a regular file, is bigger than [`MAX_FILE`] or is
    /// not ours.
    fn read(&self) -> Option<Vec<Entry>> {
        // Looked at before it is opened: a pipe put there would be waited on.
        if !fs::metadata(&self.file).ok()?.is_file() {
            return None;
        }

        let mut bytes = Vec::new();
        fs::File::open(&self.file)
            .ok()?
            .take(MAX_FILE + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() as u64 > MAX_FILE {
            return None;
        }

        let parsed: Entries = serde_json::from_slice(&bytes).ok()?;
        if parsed.version != 1 {
            return None;
        }

        let mut entries = parsed.entries;
        entries.truncate(MAX_ENTRIES);

        Some(entries)
    }
}

/// What a tag is made over: the program and each argument, every part after its length, so that no two pairs have the same
/// text (`["a b"]` and `["a", "b"]` differ).
fn signed(pair: &Pair) -> Vec<u8> {
    let mut text = CONTEXT.to_vec();
    let mut part = |bytes: &[u8]| {
        text.extend_from_slice(&(bytes.len() as u64).to_be_bytes());
        text.extend_from_slice(bytes);
    };

    part(pair.program.as_bytes());
    part(&(pair.args.len() as u64).to_be_bytes());
    for arg in &pair.args {
        part(arg.as_bytes());
    }

    // After the arguments, whose number is signed: no pair with an identity is the text of one without.
    if !pair.identity.is_empty() {
        part(pair.identity.as_bytes());
    }

    text
}

fn mac(key: &Key, pair: &Pair) -> Option<Hmac<Sha256>> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).ok()?;
    mac.update(&signed(pair));

    Some(mac)
}

fn tag(key: &Key, pair: &Pair) -> String {
    let Some(mac) = mac(key, pair) else {
        return String::new();
    };

    mac.finalize()
        .into_bytes()
        .iter()
        .fold(String::new(), |mut text, byte| {
            let _ = write!(text, "{byte:02x}");

            text
        })
}

/// Whether the tag of `entry` is the one `key` makes for its program and arguments (compared in constant time).
fn holds(key: &Key, entry: &Entry) -> bool {
    let Some(given) = unhex(&entry.tag) else {
        return false;
    };

    let pair = Pair {
        program: entry.program.clone(),
        args: entry.args.clone(),
        identity: entry.identity.clone(),
    };

    mac(key, &pair).is_some_and(|mac| mac.verify_slice(&given).is_ok())
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.is_ascii() || !text.len().is_multiple_of(2) {
        return None;
    }

    (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&text[at..at + 2], 16).ok())
        .collect()
}

/// A key store in memory for tests: no keychain is touched.
#[cfg(test)]
pub(super) struct MemoryKey {
    key: std::sync::Mutex<Option<Key>>,
    /// Why every call fails, or `None` when it works.
    fails: std::sync::Mutex<Option<KeyUnavailable>>,
}

#[cfg(test)]
impl MemoryKey {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            key: std::sync::Mutex::new(None),
            fails: std::sync::Mutex::new(None),
        })
    }

    /// A system with no keychain: every call fails.
    pub(super) fn broken() -> Arc<Self> {
        let keys = Self::new();
        keys.fail_with(Some(KeyUnavailable::NoKeychain));

        keys
    }

    /// A keychain that is locked (`working` false) or works again.
    pub(super) fn set_working(&self, working: bool) {
        self.fail_with((!working).then_some(KeyUnavailable::Failed));
    }

    fn fail_with(&self, why: Option<KeyUnavailable>) {
        *self.fails.lock().expect("lock") = why;
    }

    /// Replaces the key, as a keychain that was reset would.
    pub(super) fn replace(&self, key: Key) {
        *self.key.lock().expect("lock") = Some(key);
    }

    fn check(&self) -> Result<(), KeyUnavailable> {
        self.fails.lock().expect("lock").map_or(Ok(()), Err)
    }
}

#[cfg(test)]
impl KeyStore for MemoryKey {
    fn get(&self) -> Result<Option<Key>, KeyUnavailable> {
        self.check()?;

        Ok(*self.key.lock().expect("lock"))
    }

    fn set(&self, key: &Key) -> Result<(), KeyUnavailable> {
        self.check()?;
        *self.key.lock().expect("lock") = Some(*key);

        Ok(())
    }
}

/// The key store of a build: the system's keychain, and in the tests one in memory, so that no test touches the user's.
pub(super) fn system_keys() -> Arc<dyn KeyStore> {
    #[cfg(test)]
    {
        MemoryKey::new()
    }

    #[cfg(not(test))]
    {
        Arc::new(keychain::KeychainKey)
    }
}

#[cfg(test)]
mod tests;
