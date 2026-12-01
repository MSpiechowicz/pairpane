//! Connecting a saved connection: [`Pool::connect_saved`], and [`Pool::connect_pinned`] for an FTPS server whose certificate
//! the user trusts.

use std::io;
use std::sync::Arc;

use pairpane_core::archive::Password;
use pairpane_core::model::{ConnectOutcome, ConnectTarget, RemoteProtocol, SecretKind};

use crate::auth::Secret;
use crate::ftp;
use crate::pin::CertPin;
use crate::pool::Pool;
use crate::saved_check::invalid;
use crate::verify::HostKeyPrompt;

impl Pool {
    /// [`Pool::connect`] for an FTPS server whose certificate the user trusts although the system does not: the certificate
    /// with `pin` is accepted for it (and no other that the system does not trust). The pin is for the connection only
    /// and is never written anywhere here. `None` is [`Pool::connect`].
    ///
    /// The certificate is judged on every connection of the site, the data connections too. A revoked certificate is never
    /// accepted, and neither is one that has another pin: `PermissionDenied`, "the server's certificate is not the one trusted
    /// for this connection; the connection was refused". A site that is connected with a pin is only given to a connect with
    /// the same pin (to one with another it is refused so, to one with none as a certificate that is not trusted).
    /// `InvalidInput` for a pin with a target that is not FTPS.
    pub fn connect_pinned(
        &self,
        target: &ConnectTarget,
        secret: Option<Secret>,
        pin: Option<&CertPin>,
        prompt: Arc<dyn HostKeyPrompt>,
    ) -> io::Result<ConnectOutcome> {
        let Some(pin) = pin else {
            return self.connect(target, secret, prompt);
        };

        if target.protocol != RemoteProtocol::Ftps {
            return Err(invalid("a certificate can only be trusted for an FTPS connection"));
        }

        let shared = self.shared();

        shared.check_up()?;

        ftp::connect(shared, target, secret, Some(pin))
    }

    /// [`Pool::connect`] for a connection that has a saved password. It connects as it would with no secret; only when
    /// the server then asks for a password (as the question or as the other one it offers, so a locked key and the
    /// password method are both there) is `saved` called, once, to get the password, and the connect is made again with
    /// it as the answer to that question. A passphrase question alone never calls `saved`, and a saved password is never
    /// used for anything but the password. When `saved` has none, or the server asks for nothing, the first answer is
    /// the result; a saved password the server does not accept is the question again with `wrong` set.
    ///
    /// `pin` is the certificate the connection trusts (see [`Pool::connect_pinned`]), on both attempts. Host keys are judged
    /// as for [`Pool::connect`], by `prompt`, on both attempts (a key that was trusted on the first
    /// is not asked about again). The errors are those of [`Pool::connect`]. `saved` blocks as it likes (it reads the
    /// keychain); it is not called while the pool holds a lock.
    pub fn connect_saved(
        &self,
        target: &ConnectTarget,
        pin: Option<&CertPin>,
        saved: impl FnOnce() -> Option<Password>,
        prompt: Arc<dyn HostKeyPrompt>,
    ) -> io::Result<ConnectOutcome> {
        let first = self.connect_pinned(target, None, pin, Arc::clone(&prompt))?;

        let ConnectOutcome::SecretNeeded { secret, other, .. } = first else {
            return Ok(first);
        };

        if secret != SecretKind::Password && other != Some(SecretKind::Password) {
            return Ok(first);
        }

        let Some(value) = saved() else {
            return Ok(first);
        };

        self.connect_pinned(
            target,
            Some(Secret {
                kind: SecretKind::Password,
                value,
            }),
            pin,
            prompt,
        )
    }
}
