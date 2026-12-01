//! Trusting the certificate of a saved FTPS connection: the question, and keeping the answer with the record.
//!
//! The question is asked here, in the app, after the pool refused the certificate and returned: no turn of the pool is held
//! and no connection is open while the user decides, however long that takes. Yes writes the certificate's fingerprint to the
//! record and the connect is made again, once, with it; No writes nothing and the refusal is the user's answer. Where the
//! record was changed or forgotten meanwhile, or already has a certificate (another connect was answered first), nothing is
//! written and the refusal stands: a certificate is only kept for the connection it was asked about.
//!
//! The fingerprint is shown in the dialog only. It is kept in the record (`certificate`, which the page can read but never
//! write), and no error, note or log has it.

use std::io;

use pairpane_core::model::SavedSite;
use pairpane_remote::{CertPin, CertProblem, HostKeyPrompt, UntrustedCertificate, refused_certificate};

use super::Parts;
use crate::commands::remote::{MAX_HOST_SHOWN, shown};

/// The port of an FTP server that the connection does not name.
const FTP_PORT: u16 = 21;

const TRUSTED: &str = "The server's certificate is trusted for this connection from now on.";
const NOT_KEPT: &str = "The certificate could not be kept with the connection; you will be asked again.";

/// What the user is asked about a certificate that this computer does not trust. The dialog shows it as it is; the host and
/// the name are the user's own and are cut so that neither can fill the screen, and a line break in them cannot fake a line.
pub(in crate::commands::remote) fn question_text(question: &UntrustedCertificate) -> String {
    let problem = match question.problem {
        CertProblem::NotTrusted => "it was not issued by an authority that this computer trusts",
        CertProblem::WrongName => "it is not for the name of this server",
        CertProblem::Expired => "it has expired or is not valid yet",
    };

    format!(
        "Trust this certificate?\n\n\
         The server {host}:{port} of the saved connection {name} presents a certificate that this computer does not \
         trust: {problem}.\n\n\
         SHA-256 fingerprint: {fingerprint}\n\n\
         Only go on if you expect this certificate. OK trusts it for this saved connection from now on and connects; \
         Cancel connects to nothing.",
        host = shown(&question.host, MAX_HOST_SHOWN),
        port = question.port,
        name = shown(&question.name, MAX_HOST_SHOWN),
        fingerprint = shown(&question.fingerprint, MAX_HOST_SHOWN),
    )
}

impl Parts {
    /// Asks `prompt` whether to trust the certificate that `error` (a refused connect to `start`) says was presented, when
    /// that is one that may be asked about at all. On Yes the certificate is written to the record, when the record is still
    /// the one that was connected to and has none; the pin to connect again with and the note that says what was kept (or
    /// not). `None` for No, for an error that is not a certificate to ask about, and for a record that is gone, elsewhere or
    /// already trusting one.
    pub(super) fn trust(
        &self,
        start: &SavedSite,
        error: &io::Error,
        prompt: &dyn HostKeyPrompt,
    ) -> Option<(CertPin, &'static str)> {
        let (problem, pin) = refused_certificate(error)?;
        let question = UntrustedCertificate {
            host: start.host.clone(),
            port: start.port.unwrap_or(FTP_PORT),
            name: start.name.clone(),
            problem,
            fingerprint: pin.fingerprint(),
        };

        if !prompt.trust_certificate(&question) {
            return None;
        }

        let _held = super::held(&self.lock);
        let current = self
            .same_record(start)
            .filter(|current| current.certificate.is_none())?;
        let kept = self
            .book
            .put(SavedSite {
                certificate: Some(pin.to_hex()),
                ..current
            })
            .is_ok();

        Some((pin, if kept { TRUSTED } else { NOT_KEPT }))
    }
}
