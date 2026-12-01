//! Connecting to an FTP or FTPS server: [`connect`], which [`Pool::connect`](crate::Pool::connect) calls for a target whose
//! protocol is not SFTP.
//!
//! What it does is what the pool does for SFTP, in the same order: a server that is connected already is answered with its
//! site; an answer to a question is only taken for the question that was asked; the pool may not be full; a few connections
//! are set up at once, the others wait their turn. The sign-in is the one of [`conn`](super::conn): a question for the
//! password is the answer when the server wants one, and a password that is given is kept by the site (zeroized) for the
//! connections it opens later. The host key prompt does not apply to FTP.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use pairpane_core::archive::Password;
use pairpane_core::model::{ConnectOutcome, ConnectTarget, RemoteProtocol, SecretKind, SiteId};

use super::conn::{Dial, Opened, open};
use super::site::{Fresh, FtpSite};
use super::target::{FtpTarget, check};
use super::tls::Tls;
use crate::auth::Secret;
use crate::error::closed;
use crate::held::Held;
use crate::pool::Shared;
use crate::runtime::{call, limited};
use crate::site::SiteKey;

/// Connects to `target` (FTPS or FTP), or says what is needed to: the `secret` is the user's answer to an earlier question,
/// `None` the first time. The errors are those of [`Pool::connect`](crate::Pool::connect), and of [`open`].
pub(crate) fn connect(
    shared: &Arc<Shared>,
    target: &ConnectTarget,
    secret: Option<Secret>,
) -> io::Result<ConnectOutcome> {
    let target = check(target)?;
    let key = SiteKey::ftp(&target);

    let kind = secret.as_ref().map(|secret| secret.kind);

    if let Some(outcome) = shared.held_or_room(&key, kind, |_| Ok(()))? {
        return Ok(outcome);
    }

    let password = secret
        .filter(|secret| secret.kind == SecretKind::Password)
        .map(|secret| secret.value);
    let outcome = open_site(shared, target, key.clone(), password);

    shared.remember(key, outcome.as_ref().ok());

    outcome
}

fn open_site(
    shared: &Arc<Shared>,
    target: FtpTarget,
    key: SiteKey,
    password: Option<Password>,
) -> io::Result<ConnectOutcome> {
    let handle = shared.runtime.handle();
    let connecting = Arc::clone(&shared.connecting);
    let wait = shared.config.timeouts.handshake;
    // How many connections are being set up at once is limited: the others wait their turn, for as long as a connect may
    // take at the most (each of them is over by then, one way or the other), so that a stuck one cannot hold up all that
    // follow.
    let _turn = call(&handle, async move {
        limited(
            wait,
            async move { connecting.acquire_owned().await.map_err(|_| closed()) },
        )
        .await
    })?;
    let tls = match target.protocol {
        RemoteProtocol::Ftps => Some(Tls::new(&shared.hooks)?),
        _ => None,
    };
    let label = target.label();
    let dial = Dial {
        target,
        config: Arc::clone(&shared.config),
        runtime: handle.clone(),
        tls,
        hidden: shared.hooks.hidden(),
        limits: shared.hooks.limits(),
        pasv_only: Arc::new(AtomicBool::new(false)),
    };
    let (conn, home) = match open(&dial, password.as_ref())? {
        Opened::Open { conn, home } => (*conn, home),
        Opened::Password { wrong } => {
            return Ok(ConnectOutcome::SecretNeeded {
                secret: SecretKind::Password,
                wrong,
                other: None,
                reason: None,
            });
        }
    };
    let site = Held::Ftp(Arc::new(FtpSite::new(Fresh {
        id: SiteId(shared.next_site.fetch_add(1, Ordering::Relaxed)),
        label,
        home,
        key,
        dial,
        password,
        conn,
    })));
    let owned = Arc::clone(shared);
    let admitted = call(&handle, async move { owned.admit(site).await })?;

    Ok(admitted.outcome())
}
