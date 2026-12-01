//! Connecting a saved connection: `remote_connect_saved`.
//!
//! It connects as `remote_connect` does (the agent, the key files, a typed answer), with the saved password offered only
//! when the server asks for a password ([`Pool::connect_saved`]; a passphrase question never reads the keychain). A password
//! the user typed is kept in the keychain only when they said so (`remember`) and the sign-in with it worked; one that was
//! saved and is typed again without `remember` is removed. The password of a plain FTP connection is never kept (nor is the
//! keychain asked for one). The page never gets a password and the keychain is never a reason to fail a connect: what it
//! could not do is told in a fixed `note` of the outcome. Host keys are judged as for `remote_connect`, by the native
//! dialog, and a key that changed is refused.
//!
//! A plain FTP connection that the user did not accept (a hand-written record) is refused before anything is sent. An FTPS
//! connection that has a trusted certificate is connected with it; one that has none and is refused for a certificate the user
//! may trust is asked about in a native dialog, and the answer is kept with the record (see `trust.rs`).
//!
//! The record is read again, under the lock, wherever it matters after a connect that may have taken a long while (a dialog,
//! a slow server): the saved password is read only for a record that still has one and still leads to the server the connect
//! began with; one that is gone or leads elsewhere is left alone and a password is not kept for it. The record the page is
//! given is the one that is there when the connect is done (`null` when it was forgotten meanwhile). A password typed is
//! kept (or dropped) only for a record that still has the certificate the sign-in used (the one the record had when the
//! connect began, none for a sign-in under a certificate kept in memory only), so that a connect that began before another
//! trusted a certificate cannot leave a password for it: trusting forgets the saved password and none is kept after.
//!
//! A password goes to the keychain first and the record says so after: a crash between the two leaves an entry no record
//! points to. It is under the account of the server it was for (see `PasswordStore`), so it is never given to another one,
//! and forgetting the connection removes it.

use std::cell::Cell;
use std::io;
use std::sync::{Arc, Mutex};

use pairpane_core::archive::Password;
use pairpane_core::model::{ConnectOutcome, IpcErrorCode, RemoteProtocol, SavedConnectOutcome, SavedSite, SecretKind};
use pairpane_remote::{CertPin, HostKeyPrompt, KeychainError, PasswordStore, Secret, SiteBook, same_server};
use tauri::{AppHandle, State};

use super::saved::{Saved, check_id, failed, held};
use super::{DialogPrompt, Remotes, answer_of, connect_error};
use crate::commands::items::blocking;
use crate::error::{CommandError, CommandResult};

pub(super) mod trust;

use trust::{Accepted, Trusting};

/// The longest password kept in the keychain, in bytes.
const MAX_KEPT_BYTES: usize = 1024;

const SAVED: &str = "The password was saved in the system keychain.";
const NO_KEYCHAIN: &str = "There is no system keychain, so the password was not saved.";
const NOT_STORED: &str = "The password could not be saved in the system keychain; unlock it and try again.";
const NOT_READ: &str = "The saved password could not be read from the system keychain; unlock it and try again.";
const GONE: &str = "The saved password is no longer in the system keychain.";
const REMOVED: &str = "The saved password was removed from the system keychain.";
const NOT_REMOVED: &str = "The saved password could not be removed from the system keychain.";
const TOO_LONG: &str = "The password is too long to keep in the system keychain.";
const CHANGED: &str = "The saved connection changed while connecting, so the password was not saved.";
const OPEN: &str = "The password was not saved: this server was already connected.";
const NOT_ENCRYPTED: &str = "The password of a connection that is not encrypted is never saved.";
const NOT_ACCEPTED: &str = "Change this saved connection and tick Connect without encryption to use it.";

/// What reading the saved password came to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Read {
    /// It was not looked for (not asked for, none is saved, or the record is no longer what the connect began with).
    Not,
    /// The keychain has none.
    Missing,
    /// The keychain could not be read.
    Failed,
}

/// The parts of [`Saved`] a connect works with on its blocking thread.
struct Parts {
    book: Arc<SiteBook>,
    passwords: Arc<dyn PasswordStore>,
    lock: Arc<Mutex<()>>,
    accepted: Arc<Accepted>,
}

impl Saved {
    /// Connects the saved connection `id`, with `answer` to the question the last connect left (no saved password is read
    /// then), asking `prompt` about a new host key. The password in `answer` is kept when it is a password that signed in
    /// and `remember` is set (it is dropped from the keychain when it is not and one was kept). A password typed for a
    /// server that was connected already signed in to nothing: it is neither kept nor dropped.
    pub async fn connect(
        &self,
        remotes: &Remotes,
        id: String,
        answer: Option<Secret>,
        remember: bool,
        prompt: Arc<dyn HostKeyPrompt>,
    ) -> CommandResult<SavedConnectOutcome> {
        check_id(&id)?;

        let book = self.book()?;
        let pool = remotes.pool()?;
        let permit = remotes.begin_connect()?;
        let parts = Parts {
            book,
            passwords: Arc::clone(&self.passwords),
            lock: Arc::clone(&self.lock),
            accepted: Arc::clone(&self.accepted),
        };

        blocking(permit, move || {
            let start = parts.book.get(&id).map_err(|error| failed(&error))?;

            // A plain connection nobody accepted (the file was written by hand) is not connected, however it is asked for.
            if start.protocol == RemoteProtocol::Ftp && !start.plain_accepted {
                return Err(CommandError::new(IpcErrorCode::InvalidInput, NOT_ACCEPTED));
            }

            let target = start.target();
            let pin = start.certificate.as_deref().and_then(CertPin::parse);
            let unpinned = start.protocol == RemoteProtocol::Ftps && pin.is_none();
            let may_ask = unpinned && answer.is_none();
            // A certificate the user trusted that the record could not keep: the answer to the question that followed signs
            // in under it (once, see `trust.rs`).
            let accepted = if unpinned && answer.is_some() {
                parts.accepted.take(&start)
            } else {
                None
            };
            let typed = answer
                .as_ref()
                .filter(|answer| answer.kind == SecretKind::Password)
                .map(|answer| answer.value.clone());

            // The pool gives back a site that is open: whatever was typed was not used. Whether the password was what signed
            // in cannot be told otherwise (the agent or a key may have), so only this case is known.
            let open = typed.is_some() && (remember || start.has_password) && pool.is_connected(&target);

            let read = Cell::new(Read::Not);
            let attempt = |pin: Option<&CertPin>, answer: Option<Secret>| {
                if answer.is_none() && start.has_password {
                    pool.connect_saved(&target, pin, || parts.read(&start, &read), Arc::clone(&prompt))
                } else {
                    pool.connect_pinned(&target, answer, pin, Arc::clone(&prompt))
                }
            };
            let mut trusted = None;
            let first = attempt(pin.as_ref().or(accepted.as_ref().map(|taken| &taken.pin)), answer);

            // Asked for the password again (it was wrong): the answer after it is still under the certificate.
            if let (Some(taken), Ok(ConnectOutcome::SecretNeeded { .. })) = (accepted, &first) {
                parts.give_back(&start, taken);
            }

            let outcome = match first {
                // The certificate is not one the system trusts: a saved connection may be told to trust it (once, and
                // only when no answer was typed, so that no question comes after a password was). The connect after Yes
                // has no saved password (see `trust.rs`): the server that asks for one gets the question for it.
                Err(error) if may_ask => match parts.trust(&start, &error, prompt.as_ref()) {
                    Trusting::Yes(pin, note) => {
                        trusted = Some(note);

                        // Whatever it comes to, the user is told that the certificate is kept, also when it is an error.
                        pool.connect_pinned(&target, None, Some(&pin), Arc::clone(&prompt))
                            .map_err(|error| connect_error(&noted(&error, note)))?
                    }
                    Trusting::Refused(note) => return Err(connect_error(&noted(&error, note))),
                    Trusting::No => return Err(connect_error(&error)),
                },
                result => result.map_err(|error| connect_error(&error))?,
            };

            let mut note = match read.get() {
                Read::Missing => parts.forget_missing(&start),
                Read::Failed => Some(NOT_READ),
                Read::Not => None,
            };

            if let (ConnectOutcome::Connected { .. }, Some(password)) = (&outcome, typed) {
                note = if start.protocol == RemoteProtocol::Ftp {
                    remember.then_some(NOT_ENCRYPTED)
                } else if open {
                    remember.then_some(OPEN)
                } else {
                    parts.after_typed(&start, &password, remember)
                };
            }

            Ok(SavedConnectOutcome {
                outcome,
                site: parts.current(&start),
                note: join(trusted, note),
            })
        })
        .await?
    }
}

/// `error` with `note` after its text, so that a connect that failed still says what was done before it.
fn noted(error: &io::Error, note: &str) -> io::Error {
    io::Error::new(error.kind(), format!("{error} {note}"))
}

/// The notes of one connect, as one text (each is a sentence), or `None` when there are none.
fn join(first: Option<&str>, second: Option<&str>) -> Option<String> {
    match (first, second) {
        (Some(first), Some(second)) => Some(format!("{first} {second}")),
        (one, other) => one.or(other).map(str::to_owned),
    }
}

impl Parts {
    /// The saved password, once, for a record that still has one and still leads where `start` did (the lock is held
    /// across the check and the keychain, so that the record cannot change in between); `None` (and what happened in
    /// `read`) when it cannot be had.
    fn read(&self, start: &SavedSite, read: &Cell<Read>) -> Option<Password> {
        let _held = held(&self.lock);
        let current = self.same_record(start).filter(|current| current.has_password)?;

        match self.passwords.get(&current) {
            Ok(Some(password)) => Some(password),
            Ok(None) => {
                read.set(Read::Missing);

                None
            }
            Err(_) => {
                read.set(Read::Failed);

                None
            }
        }
    }

    /// The keychain has no password for a record that says it has: the record stops saying so, and the user is told, unless
    /// the record is gone or leads elsewhere by now.
    fn forget_missing(&self, start: &SavedSite) -> Option<&'static str> {
        let _held = held(&self.lock);
        let current = self.same_record(start)?;

        self.mark(&current, false);

        Some(GONE)
    }

    /// The user typed a password and it signed in: keeps it (`remember`), or drops the one that was kept.
    fn after_typed(&self, start: &SavedSite, password: &Password, remember: bool) -> Option<&'static str> {
        if remember && password.as_bytes().len() > MAX_KEPT_BYTES {
            return Some(TOO_LONG);
        }

        let _held = held(&self.lock);
        // A record that is gone, leads elsewhere, or has another certificate than the sign-in used (another connect trusted
        // one meanwhile: the record has `start`'s, which is none for a sign-in under a certificate that was only kept in
        // memory) has no password of this connection to keep or drop.
        let Some(current) = self
            .same_record(start)
            .filter(|current| current.certificate == start.certificate)
        else {
            return remember.then_some(CHANGED);
        };

        if remember {
            Some(self.keep(password, &current))
        } else if current.has_password {
            Some(self.drop_kept(&current))
        } else {
            None
        }
    }

    /// The record of `start` as it is now, when it still leads to the same server.
    fn same_record(&self, start: &SavedSite) -> Option<SavedSite> {
        self.book
            .get(&start.id)
            .ok()
            .filter(|current| same_server(current, start))
    }

    /// The record of `start` as it is now (it may have been changed meanwhile), `None` when it is gone. A file that cannot
    /// be read now leaves `start`, the last that was known.
    fn current(&self, start: &SavedSite) -> Option<SavedSite> {
        let _held = held(&self.lock);

        match self.book.get(&start.id) {
            Ok(current) => Some(current),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(_) => Some(start.clone()),
        }
    }

    /// Writes the record `site` with `has_password`; whether it was written.
    fn mark(&self, site: &SavedSite, has_password: bool) -> bool {
        self.book
            .put(SavedSite {
                has_password,
                ..site.clone()
            })
            .is_ok()
    }

    /// Under the lock: the password in the keychain first, then the record says so.
    fn keep(&self, password: &Password, current: &SavedSite) -> &'static str {
        if let Err(error) = self.passwords.set(current, password) {
            return match error {
                KeychainError::Unavailable => NO_KEYCHAIN,
                KeychainError::Failed => NOT_STORED,
            };
        }

        if self.mark(current, true) {
            return SAVED;
        }

        // The record cannot say it: no password is left that nothing points to, and the record does not claim one (it may
        // have claimed the one that was replaced).
        let _ = self.passwords.delete(current);
        let _ = self.mark(current, false);

        NOT_STORED
    }

    /// Under the lock: the password out of the keychain first, then the record says so (a second try when it cannot).
    fn drop_kept(&self, current: &SavedSite) -> &'static str {
        if self.passwords.delete(current).is_err() {
            return NOT_REMOVED;
        }

        let _ = self.mark(current, false) || self.mark(current, false);

        REMOVED
    }
}

/// Connects the saved connection `id`. The answer to the last question is `secret` with its `kind` (both, or neither);
/// `remember` keeps a password that signed in in the system keychain. The page is given the record and a `note` of what the
/// keychain did or could not do, never a password.
#[tauri::command]
pub async fn remote_connect_saved(
    app: AppHandle,
    remotes: State<'_, Remotes>,
    saved: State<'_, Saved>,
    id: String,
    secret: Option<String>,
    kind: Option<SecretKind>,
    remember: bool,
) -> CommandResult<SavedConnectOutcome> {
    // First of all: the secret is zeroized when dropped, whatever refuses the command.
    let answer = answer_of(secret, kind)?;

    saved
        .connect(&remotes, id, answer, remember, Arc::new(DialogPrompt { app }))
        .await
}
