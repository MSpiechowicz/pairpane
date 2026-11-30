//! Connecting a saved connection: [`Pool::connect_saved`].

use std::io;
use std::sync::Arc;

use pairpane_core::archive::Password;
use pairpane_core::model::{ConnectOutcome, ConnectTarget, SecretKind};

use crate::auth::Secret;
use crate::pool::Pool;
use crate::verify::HostKeyPrompt;

impl Pool {
    /// [`Pool::connect`] for a connection that has a saved password. It connects as it would with no secret; only when
    /// the server then asks for a password (as the question or as the other one it offers, so a locked key and the
    /// password method are both there) is `saved` called, once, to get the password, and the connect is made again with
    /// it as the answer to that question. A passphrase question alone never calls `saved`, and a saved password is never
    /// used for anything but the password. When `saved` has none, or the server asks for nothing, the first answer is
    /// the result; a saved password the server does not accept is the question again with `wrong` set.
    ///
    /// Host keys are judged as for [`Pool::connect`], by `prompt`, on both attempts (a key that was trusted on the first
    /// is not asked about again). The errors are those of [`Pool::connect`]. `saved` blocks as it likes (it reads the
    /// keychain); it is not called while the pool holds a lock.
    pub fn connect_saved(
        &self,
        target: &ConnectTarget,
        saved: impl FnOnce() -> Option<Password>,
        prompt: Arc<dyn HostKeyPrompt>,
    ) -> io::Result<ConnectOutcome> {
        let first = self.connect(target, None, Arc::clone(&prompt))?;

        let ConnectOutcome::SecretNeeded { secret, other, .. } = first else {
            return Ok(first);
        };

        if secret != SecretKind::Password && other != Some(SecretKind::Password) {
            return Ok(first);
        }

        let Some(value) = saved() else {
            return Ok(first);
        };

        self.connect(
            target,
            Some(Secret {
                kind: SecretKind::Password,
                value,
            }),
            prompt,
        )
    }
}
