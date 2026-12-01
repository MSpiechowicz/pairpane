//! Connecting to an FTP or FTPS server: [`connect`], which [`Pool::connect`](crate::Pool::connect) calls for a target whose
//! protocol is not SFTP.
//!
//! What it does is what the pool does for SFTP, in the same order: a server that is connected already is answered with its
//! site; an answer to a question is only taken for the question that was asked; the pool may not be full; a few connections
//! are set up at once, the others wait their turn. The sign-in is the one of [`conn`](super::conn): a question for the
//! password is the answer when the server wants one, and a password that is given is kept by the site (zeroized) for the
//! connections it opens later. The host key prompt does not apply to FTP.
//!
//! A pin ([`CertPin`]) is the certificate the user trusts for an FTPS site although the system does not. A site that was
//! opened with a pin is held by it, also when the system trusted the first certificate (its connections accept that pin
//! later, so a job of another connect would run under it): it is only handed to a connect that has the same pin (see
//! [`trusts`]). One with another pin is refused as a certificate that changed, and one with none as a certificate that is
//! not trusted, with no question, so that a connect that does not know the pin does not use a connection that depends on
//! it. That holds for as long as the site is open: until it is disconnected, another connect to the same server without
//! that pin (or with another) is refused, also one made after the pin was removed from the saved connection. A site opened
//! without a pin accepts none, and is handed to any connect.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use pairpane_core::archive::Password;
use pairpane_core::model::{ConnectOutcome, ConnectTarget, RemoteProtocol, SecretKind, SiteId};
use tokio::sync::watch;

use super::conn::{Dial, Opened, open};
use super::site::{Fresh, FtpSite};
use super::target::{FtpTarget, check};
use super::tls::{Refused, Tls};
use crate::auth::Secret;
use crate::held::Held;
use crate::pin::CertPin;
use crate::pool::{Shared, wait_turn};
use crate::runtime::call;
use crate::site::SiteKey;

/// Connects to `target` (FTPS or FTP), or says what is needed to: the `secret` is the user's answer to an earlier question,
/// `None` the first time, and `pin` the certificate to trust although the system does not (FTPS only, the caller checks).
/// The errors are those of [`Pool::connect`](crate::Pool::connect), and of [`open`].
pub(crate) fn connect(
    shared: &Arc<Shared>,
    target: &ConnectTarget,
    secret: Option<Secret>,
    pin: Option<&CertPin>,
) -> io::Result<ConnectOutcome> {
    let target = check(target)?;
    let key = SiteKey::ftp(&target);

    let kind = secret.as_ref().map(|secret| secret.kind);

    if let Some(outcome) = shared.held_or_room(&key, kind, |held| trusts(held, pin))? {
        return Ok(outcome);
    }

    let password = secret
        .filter(|secret| secret.kind == SecretKind::Password)
        .map(|secret| secret.value);
    let outcome = open_site(shared, target, key.clone(), password, pin);

    shared.remember(key, outcome.as_ref().ok());

    outcome
}

/// Whether the held site may be handed to a connect with `pin`: when it was opened with a pin, the connect must have the
/// same one.
fn trusts(held: &Held, pin: Option<&CertPin>) -> io::Result<()> {
    let Held::Ftp(site) = held else {
        return Ok(());
    };
    let Some(held) = site.pin() else {
        return Ok(());
    };

    match pin {
        Some(pin) if *pin == held => Ok(()),
        Some(_) => Err(Refused::Changed.plain()),
        None => Err(Refused::NotTrusted.plain()),
    }
}

fn open_site(
    shared: &Arc<Shared>,
    target: FtpTarget,
    key: SiteKey,
    password: Option<Password>,
    pin: Option<&CertPin>,
) -> io::Result<ConnectOutcome> {
    let handle = shared.runtime.handle();
    let connecting = Arc::clone(&shared.connecting);
    let wait = shared.config.timeouts.handshake;
    // How many connections are being set up at once is limited: the others wait their turn (see `wait_turn`).
    let _turn = call(&handle, wait_turn(connecting, wait))?;
    let tls = match target.protocol {
        RemoteProtocol::Ftps => Some(Tls::new(&shared.hooks, pin.cloned())?),
        _ => None,
    };
    let label = target.label();
    let (closing, closing_seen) = watch::channel(false);
    let dial = Dial {
        target,
        config: Arc::clone(&shared.config),
        runtime: handle.clone(),
        tls,
        hidden: shared.hooks.hidden(),
        limits: shared.hooks.limits(),
        pasv_only: Arc::new(AtomicBool::new(false)),
        closing: closing_seen,
    };
    let (conn, home) = match open(&dial, password.as_ref(), |_| Ok(()))? {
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
        closing,
    })));
    let owned = Arc::clone(shared);
    let admitted = call(&handle, async move { owned.admit(site).await })?;

    // A connect to the same server that was first holds the place: its site is handed over only as a held one is.
    trusts(&admitted, pin)?;

    Ok(admitted.outcome())
}
