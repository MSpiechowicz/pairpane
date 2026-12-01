//! Trusting the certificate of a saved FTPS connection: the question, and keeping the answer with the record.
//!
//! The question is asked here, in the app, after the pool refused the certificate and returned: no turn of the pool is held
//! and no connection is open while the user decides, however long that takes. Yes writes the certificate's fingerprint to the
//! record and the connect is made again, once, with it; No writes nothing and the refusal is the user's answer. Where the
//! record was changed or forgotten meanwhile, or already has another certificate, nothing is written and the refusal stands:
//! a certificate is only kept for the connection it was asked about. One that already has this very certificate (another
//! connect that was asked the same was answered first) goes on with it.
//!
//! The saved password is not sent to a certificate that was just trusted, and is not kept for it: Yes forgets it. Under the
//! lock that writes the certificate the password is removed from the keychain first and the record says so with the
//! certificate (`hasPassword` false), so that no later connect, which would have the certificate and the saved password
//! together, can hand it to a server that was only trusted at that moment. A keychain that cannot remove it keeps the
//! record as it is and the certificate is not trusted (the refusal says why). The connect after Yes has no password, so a
//! server that asks for one gets the question for it, and the user types it once (and may tick Remember password: a
//! connect that has the certificate kept uses a saved password as before). Whether the question warns about the saved
//! password is decided when it is asked, by the record as it is then (the one of the connect when that is gone); Yes reads
//! the record again, under the lock.
//!
//! A record that says it has no password gets the same removal, best effort: an entry that a crash left in the keychain (the
//! password is kept before the record says so) is removed too, and whatever the keychain answers, the certificate is trusted.
//!
//! A certificate that could not be written to the record (its saved password was forgotten by then, as above) is trusted for
//! the connect that was asked and is kept in memory for the next one that has an answer to its question (see [`Accepted`]),
//! so that the password typed signs in under it. It is used once: it ends when the question is asked again, when the record
//! is changed or forgotten (also while a connect that took it is signing in: what it gives back is dropped), and when an
//! answered connect used it and signed in or was refused. A password typed under it may be kept (the record has no
//! certificate then, and is asked about again at the next connect without an answer).
//!
//! The fingerprint is shown in the dialog only. It is kept in the record (`certificate`, which the page can read but never
//! write), and no error, note or log has it.

use std::collections::HashMap;
use std::io;
use std::sync::{Mutex, PoisonError};

use pairpane_core::model::SavedSite;
use pairpane_remote::{CertPin, CertProblem, HostKeyPrompt, UntrustedCertificate, refused_certificate, same_server};

use super::{Parts, held};
use crate::commands::remote::{MAX_HOST_SHOWN, shown};

/// The port of an FTP server that the connection does not name.
const FTP_PORT: u16 = 21;

const TRUSTED: &str = "The server's certificate is trusted for this connection from now on.";
const NOT_SENT: &str = "This connection has a saved password. If you trust this certificate, the saved password is \
                        forgotten and not sent: you type the password again to sign in, and may tick Remember password \
                        to keep it.";
const NOT_FORGOTTEN: &str =
    "The saved password could not be removed from the system keychain, so the certificate was not trusted.";
const NOT_KEPT: &str = "The certificate could not be kept with the connection; you will be asked again.";

/// What the user is asked about a certificate that this computer does not trust. The dialog shows it as it is; the host and
/// the name are the user's own and are cut so that neither can fill the screen, and a line break in them cannot fake a line.
pub(in crate::commands::remote) fn question_text(question: &UntrustedCertificate) -> String {
    let problem = match question.problem {
        CertProblem::NotTrusted => "it was not issued by an authority that this computer trusts",
        CertProblem::WrongName => "it is not for the name of this server",
        CertProblem::Expired => "it has expired or is not valid yet",
    };

    let warning = if question.has_password {
        format!("{NOT_SENT}\n\n")
    } else {
        String::new()
    };

    format!(
        "Trust this certificate?\n\n\
         The server {host}:{port} of the saved connection {name} presents a certificate that this computer does not \
         trust: {problem}.\n\n\
         SHA-256 fingerprint: {fingerprint}\n\n\
         {warning}\
         Only go on if you expect this certificate. OK trusts it for this saved connection from now on and connects; \
         Cancel connects to nothing.",
        host = shown(&question.host, MAX_HOST_SHOWN),
        port = question.port,
        name = shown(&question.name, MAX_HOST_SHOWN),
        fingerprint = shown(&question.fingerprint, MAX_HOST_SHOWN),
    )
}

/// The certificates that the user trusted and that could not be written to their record, by the id of the record, for the
/// next connect that has an answer to its question in this run of the app. Each is for the server the record led to then,
/// is used once (a connect that took it and was asked for the password again gives it back, see [`Taken`]), and is dropped
/// when the record is changed or forgotten, when it is asked about again, and when the app ends.
#[derive(Default)]
pub(in crate::commands::remote) struct Accepted(Mutex<Kept>);

#[derive(Default)]
struct Kept {
    entries: HashMap<String, (SavedSite, CertPin)>,
    /// How many times each record was cleared (see [`Accepted::clear`]), so that what a connect took before a clear is not
    /// given back after it.
    generations: HashMap<String, u64>,
}

/// A certificate taken from [`Accepted`] and the generation of its record at that time.
pub(super) struct Taken {
    pub(super) pin: CertPin,
    generation: u64,
}

impl Accepted {
    fn state(&self) -> std::sync::MutexGuard<'_, Kept> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Keeps `pin` for the next answered connect of the record `site`, in place of what was kept for it.
    pub(super) fn put(&self, site: &SavedSite, pin: CertPin) {
        self.state().entries.insert(site.id.clone(), (site.clone(), pin));
    }

    /// Takes the certificate kept for `site`, when it was kept for the server `site` leads to.
    pub(super) fn take(&self, site: &SavedSite) -> Option<Taken> {
        let mut state = self.state();
        let (kept, pin) = state.entries.remove(&site.id)?;
        let generation = state.generations.get(&site.id).copied().unwrap_or_default();

        same_server(&kept, site).then_some(Taken { pin, generation })
    }

    /// Gives `taken` back for `site`, unless the record was cleared since it was taken (an edit, a forget or a new question
    /// is the end of what was trusted before it) or something else is kept for it now.
    pub(super) fn give_back(&self, site: &SavedSite, taken: Taken) {
        let mut state = self.state();

        if state.generations.get(&site.id).copied().unwrap_or_default() == taken.generation
            && !state.entries.contains_key(&site.id)
        {
            state.entries.insert(site.id.clone(), (site.clone(), taken.pin));
        }
    }

    /// Forgets what was kept for the record `id`, and what a connect has taken for it and not given back yet.
    pub(in crate::commands::remote) fn clear(&self, id: &str) {
        let mut state = self.state();

        state.entries.remove(id);

        let generation = state.generations.entry(id.to_owned()).or_default();

        *generation = generation.wrapping_add(1);
    }
}

/// What the answer to the question about a certificate comes to.
pub(super) enum Trusting {
    /// Connect again with the certificate, and say `note`.
    Yes(CertPin, &'static str),
    /// The user said no, or the certificate is not one to ask about, or the record is not the one that was asked about: the
    /// refusal stands.
    No,
    /// The certificate was not trusted for a reason that `note` says: the refusal stands with it.
    Refused(&'static str),
}

impl Parts {
    /// Asks `prompt` whether to trust the certificate that `error` (a refused connect to `start`) says was presented, when
    /// that is one that may be asked about at all. On Yes the certificate is written to the record, when the record is still
    /// the one that was connected to and has none (with the saved password gone, see the module docs); the pin to connect
    /// again with and the note that says what was kept (or not). No for No, for an error that is not a certificate to ask
    /// about, and for a record that is gone, elsewhere or already trusting another one (the same one is gone on with).
    pub(super) fn trust(&self, start: &SavedSite, error: &io::Error, prompt: &dyn HostKeyPrompt) -> Trusting {
        let Some((problem, pin)) = refused_certificate(error) else {
            return Trusting::No;
        };
        // Whether the question warns about the saved password is decided now, by the record as it is when the question is
        // asked (it may have changed since the connect began), `start` being what is known when the record is gone.
        let has_password = {
            let _held = held(&self.lock);

            self.same_record(start)
                .map_or(start.has_password, |current| current.has_password)
        };
        let question = UntrustedCertificate {
            host: start.host.clone(),
            port: start.port.unwrap_or(FTP_PORT),
            name: start.name.clone(),
            problem,
            fingerprint: pin.fingerprint(),
            has_password,
        };
        let yes = prompt.trust_certificate(&question);

        // Whatever was kept in memory for this record was for an earlier question.
        self.accepted.clear(&start.id);

        if !yes {
            return Trusting::No;
        }

        let _held = held(&self.lock);
        let Some(current) = self.same_record(start) else {
            return Trusting::No;
        };

        match &current.certificate {
            None => {}
            // Another connect that was asked the same was answered first: its answer is the certificate this one was just
            // told to trust, so it goes on with it. Any other certificate is not the one that was asked about.
            Some(kept) if *kept == pin.to_hex() => return Trusting::Yes(pin, TRUSTED),
            Some(_) => return Trusting::No,
        }

        // The password out of the keychain first, then the record says so with the certificate (the order of `drop_kept`).
        if current.has_password {
            if self.passwords.delete(&current).is_err() {
                return Trusting::Refused(NOT_FORGOTTEN);
            }
        } else {
            // An entry that no record points to (a crash between the keychain and the record when a password was kept) must
            // not be found by a connect that has the certificate: removed when it can be, and trust never waits on it.
            let _ = self.passwords.delete(&current);
        }

        let kept = self
            .book
            .put(SavedSite {
                certificate: Some(pin.to_hex()),
                has_password: false,
                ..current.clone()
            })
            .is_ok();

        if kept {
            return Trusting::Yes(pin, TRUSTED);
        }

        self.accepted.put(&current, pin.clone());

        Trusting::Yes(pin, NOT_KEPT)
    }

    /// Gives back what [`Accepted::take`] took for `start`, when the record is still the one it was taken for and was not
    /// changed, forgotten or asked about since.
    pub(super) fn give_back(&self, start: &SavedSite, taken: Taken) {
        let _held = held(&self.lock);

        if self.same_record(start).is_some() {
            self.accepted.give_back(start, taken);
        }
    }
}
