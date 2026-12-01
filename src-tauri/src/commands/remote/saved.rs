//! The saved connections (SFTP, FTPS and FTP): `sites_list`, `sites_save` and `sites_forget`, over the file `sites.json` of the app's
//! settings folder ([`SiteBook`]) and the passwords in the system keychain ([`PasswordStore`]). Connecting one is
//! `saved_connect.rs`.
//!
//! A password never reaches the page, a file, a log, an error or a note: the records have only `hasPassword`, the
//! keychain is told the password and nothing else, and every text sent to the page is fixed (none holds a host, port, user,
//! path or secret). What the page sent is checked on the command's thread, before any thread is taken or anything is read.
//! Every call of the keychain and of the file is on a blocking thread, and the three commands share one place
//! ([`ThreadCap`]), so a keychain that waits to be unlocked holds one thread and the others are refused as busy. Each
//! read-modify-write of the file holds `lock`, which `saved_connect.rs` takes for its own.
//!
//! The password of a connection is removed from the keychain before its record is written or forgotten: a keychain that
//! cannot do it keeps the record as it is, and the user is told (the password would stay behind, unreachable, otherwise).

use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use pairpane_core::model::{IpcErrorCode, RemoteProtocol, SavedSite, SavedSiteInput, SavedSites};
use pairpane_remote::{PasswordStore, SiteBook, new_site_id, same_server, site_from, valid_site_id};
use tauri::State;

use super::saved_connect::trust::Accepted;
use crate::commands::items::blocking;
use crate::commands::limit::{Permit, ThreadCap};
use crate::error::{CommandError, CommandResult};

/// Saved-connection commands that may be outstanding at once.
const THREADS: usize = 1;

/// How often an id is made again when it is taken already (128 random bits: it never is).
const ID_TRIES: usize = 8;

/// Not an id of any record: only to check the rest of an input before anything is read.
const NO_ID: &str = "00000000000000000000000000000000";

const NOT_ACCEPTED: &str = "Tick Connect without encryption to save a plain FTP connection.";
const NOT_KNOWN: &str = "This saved connection is not known.";
const BUSY: &str = "The saved connections are busy; try again shortly.";
const NO_PLACE: &str = "There is no place to keep saved connections on this system.";
const NOT_READ: &str = "The saved connections could not be read.";
const NOT_SAVED: &str = "The saved connections could not be saved.";
const NOT_CHANGED: &str =
    "The saved password could not be removed from the system keychain, so the connection was not changed.";
const NOT_FORGOTTEN: &str =
    "The saved password could not be removed from the system keychain, so the connection was not forgotten.";

/// The saved connections and the keychain their passwords are kept in.
pub struct Saved {
    /// `None` when there is no settings folder.
    pub(super) book: Option<Arc<SiteBook>>,
    pub(super) passwords: Arc<dyn PasswordStore>,
    /// Held around every read-modify-write of the file, on blocking threads only.
    pub(super) lock: Arc<Mutex<()>>,
    /// Certificates trusted by hand that no record could keep (see `saved_connect/trust.rs`).
    pub(super) accepted: Arc<Accepted>,
    threads: ThreadCap,
}

impl Saved {
    /// The connections of `file` (without one nothing can be kept) and their passwords in `passwords`.
    pub fn new(file: Option<PathBuf>, passwords: Arc<dyn PasswordStore>) -> Self {
        Self {
            book: file.map(|file| Arc::new(SiteBook::new(file))),
            passwords,
            lock: Arc::default(),
            accepted: Arc::default(),
            threads: ThreadCap::default(),
        }
    }

    /// Every connection and whether the keychain can hold a password, or what keeps the file from being used.
    pub(super) async fn list(&self) -> CommandResult<SavedSites> {
        let permit = self.begin()?;
        let passwords = Arc::clone(&self.passwords);
        let Some(book) = self.book.clone() else {
            let keychain = blocking(permit, move || passwords.available()).await?;

            return Ok(SavedSites {
                sites: Vec::new(),
                problem: Some(NO_PLACE.to_owned()),
                keychain,
            });
        };

        blocking(permit, move || {
            let keychain = passwords.available();

            Ok(match book.list() {
                Ok(sites) => SavedSites {
                    sites,
                    problem: None,
                    keychain,
                },
                Err(error) => SavedSites {
                    sites: Vec::new(),
                    problem: Some(match error.kind() {
                        io::ErrorKind::InvalidData => error.to_string(),
                        _ => NOT_READ.to_owned(),
                    }),
                    keychain,
                },
            })
        })
        .await?
    }

    /// Saves `input`: a new connection (no id), or the one with its id. An edit keeps the password only while the keychain
    /// is asked to and the host, port and user are the same; otherwise it is removed first.
    pub(super) async fn save(&self, input: SavedSiteInput) -> CommandResult<SavedSite> {
        // Everything but the id is checked now; the record is made again where it is written.
        site_from(input.clone(), NO_ID.to_owned(), false).map_err(|error| failed(&error))?;

        if input.id.as_deref().is_some_and(|id| !valid_site_id(id)) {
            return Err(CommandError::new(IpcErrorCode::InvalidInput, NOT_KNOWN));
        }

        let accepted = Arc::clone(&self.accepted);

        self.work()?
            .run(move |book, passwords| match input.id.clone() {
                None => add(book, input),
                Some(id) => {
                    // What was trusted for the record, and not kept, is not for what it is changed to.
                    accepted.clear(&id);

                    edit(book, passwords, id, input)
                }
            })
            .await
    }

    /// Forgets the connection with `id`, its password first.
    pub(super) async fn forget(&self, id: String) -> CommandResult<()> {
        check_id(&id)?;

        let accepted = Arc::clone(&self.accepted);

        self.work()?
            .run(move |book, passwords| {
                accepted.clear(&id);

                let site = book.get(&id).map_err(|error| failed(&error))?;

                // One that was kept without its record (a crash between the two) is removed with it; only a record that says
                // it has a password is kept for a keychain that will not give it up.
                if passwords.delete(&site).is_err() && site.has_password {
                    return Err(CommandError::new(IpcErrorCode::Io, NOT_FORGOTTEN));
                }

                book.remove(&id).map_err(|error| failed(&error))
            })
            .await
    }

    /// The place for the one command that may run (busy when it is taken) and what a write works with.
    fn work(&self) -> CommandResult<Work> {
        Ok(Work {
            permit: self.begin()?,
            book: self.book()?,
            passwords: Arc::clone(&self.passwords),
            lock: Arc::clone(&self.lock),
        })
    }

    /// A place for the one command that may run, or busy.
    fn begin(&self) -> CommandResult<Permit> {
        self.threads
            .acquire(THREADS)
            .ok_or_else(|| CommandError::new(IpcErrorCode::Busy, BUSY))
    }

    pub(super) fn book(&self) -> CommandResult<Arc<SiteBook>> {
        self.book
            .clone()
            .ok_or_else(|| CommandError::new(IpcErrorCode::Unsupported, NO_PLACE))
    }
}

/// What a command that reads and writes the file works with: its place, and the file, the keychain and the lock.
struct Work {
    permit: Permit,
    book: Arc<SiteBook>,
    passwords: Arc<dyn PasswordStore>,
    lock: Arc<Mutex<()>>,
}

impl Work {
    /// Runs `change` on a blocking thread that holds the place and the lock until it ends.
    async fn run<T: Send + 'static>(
        self,
        change: impl FnOnce(&SiteBook, &dyn PasswordStore) -> CommandResult<T> + Send + 'static,
    ) -> CommandResult<T> {
        blocking(self.permit, move || {
            let _held = held(&self.lock);

            change(&self.book, self.passwords.as_ref())
        })
        .await?
    }
}

/// An id that is one; nothing else is looked at before it is.
pub(super) fn check_id(id: &str) -> CommandResult<()> {
    if valid_site_id(id) {
        Ok(())
    } else {
        Err(CommandError::new(IpcErrorCode::InvalidInput, NOT_KNOWN))
    }
}

pub(super) fn held(lock: &Mutex<()>) -> MutexGuard<'_, ()> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A new connection, with an id that no other has. A plain FTP connection is only saved with the user's acceptance that it
/// is not encrypted.
fn add(book: &SiteBook, input: SavedSiteInput) -> CommandResult<SavedSite> {
    if input.protocol == RemoteProtocol::Ftp && !input.accept_plain {
        return Err(CommandError::new(IpcErrorCode::InvalidInput, NOT_ACCEPTED));
    }

    for _ in 0..ID_TRIES {
        let id = new_site_id().map_err(|error| failed(&error))?;

        match book.get(&id) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let site = site_from(input, id, false).map_err(|error| failed(&error))?;

                book.put(site.clone()).map_err(|error| failed(&error))?;

                return Ok(site);
            }
            Ok(_) => {}
            Err(error) => return Err(failed(&error)),
        }
    }

    Err(CommandError::new(IpcErrorCode::Io, NOT_SAVED))
}

/// The connection `id` as `input` says. Its password is removed from the keychain first when it is not to be kept (the user
/// asked, or the host, port or user changed: it is not for the server it would go to); where that fails, nothing changes.
///
/// What the user accepted or trusted is kept only for the server it was given for: a plain FTP connection stays accepted
/// while the protocol, host, port and user are the same (or when the user accepts it again), and an FTPS connection keeps
/// its trusted certificate only while they are the same and the user keeps it. The page can never give a certificate.
fn edit(book: &SiteBook, passwords: &dyn PasswordStore, id: String, input: SavedSiteInput) -> CommandResult<SavedSite> {
    let old = book.get(&id).map_err(|error| failed(&error))?;
    let mut site = site_from(input.clone(), id.clone(), old.has_password).map_err(|error| failed(&error))?;
    let same = same_server(&old, &site);

    site.plain_accepted = site.protocol == RemoteProtocol::Ftp && (input.accept_plain || (old.plain_accepted && same));
    site.certificate = old
        .certificate
        .clone()
        .filter(|_| site.protocol == RemoteProtocol::Ftps && input.keep_certificate && same);

    // Before the password is touched: a plain connection that is not accepted is refused with everything as it was.
    if site.protocol == RemoteProtocol::Ftp && !site.plain_accepted {
        return Err(CommandError::new(IpcErrorCode::InvalidInput, NOT_ACCEPTED));
    }

    let drop_password = old.has_password && !(input.keep_password && same);

    if drop_password {
        // The record must be one the book takes (its name free, room for it) before the password goes, which cannot be
        // undone: a refused edit then leaves both as they were.
        let mut kept_out = site.clone();
        kept_out.has_password = false;
        book.check_put(&kept_out).map_err(|error| failed(&error))?;

        // Under the binding of the server the password was kept for: the record as it was, not as it is to become.
        passwords
            .delete(&old)
            .map_err(|_| CommandError::new(IpcErrorCode::Io, NOT_CHANGED))?;

        site.has_password = false;
    } else if !same {
        // A password a crash left behind for the old server (the record did not say it): nothing could reach it after
        // the change, so it goes now, best effort.
        let _ = passwords.delete(&old);
    }

    if let Err(error) = book.put(site.clone()) {
        if drop_password {
            // The password is gone: the record must not say it is there.
            let _ = book.put(SavedSite {
                has_password: false,
                ..old
            });
        }

        return Err(failed(&error));
    }

    Ok(site)
}

/// What the page is told of a refusal of the book: its own text (fixed, with nothing of the user's in it) and the code its
/// kind says. A kind that is not one of its own gets a text of ours.
pub(super) fn failed(error: &io::Error) -> CommandError {
    let (code, text) = match error.kind() {
        io::ErrorKind::InvalidInput => (IpcErrorCode::InvalidInput, error.to_string()),
        io::ErrorKind::NotFound => (IpcErrorCode::NotFound, error.to_string()),
        io::ErrorKind::InvalidData => (IpcErrorCode::Io, error.to_string()),
        _ => (IpcErrorCode::Io, NOT_SAVED.to_owned()),
    };

    tracing::debug!(kind = ?error.kind(), "the saved connections were refused");

    CommandError::fixed(code, text)
}

/// Every saved connection (sorted by name), why they cannot be used when that is so, and whether there is a keychain.
#[tauri::command]
pub async fn sites_list(saved: State<'_, Saved>) -> CommandResult<SavedSites> {
    saved.list().await
}

/// Saves a connection: a new one (no `id`) or the edit of one. A password is not part of it (see `remote_connect_saved`);
/// `keepPassword` says whether the one that is kept stays, when the server is the same.
#[tauri::command]
pub async fn sites_save(saved: State<'_, Saved>, site: SavedSiteInput) -> CommandResult<SavedSite> {
    saved.save(site).await
}

/// Forgets a saved connection and its password. A connection that is open stays open.
#[tauri::command]
pub async fn sites_forget(saved: State<'_, Saved>, id: String) -> CommandResult<()> {
    saved.forget(id).await
}
