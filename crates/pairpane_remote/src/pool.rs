//! The set of servers the app is connected to: [`Pool`].

use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use pairpane_core::model::{ConnectOutcome, ConnectTarget, RemoteProtocol, SecretKind, SiteId, SshHost};
use pairpane_core::vfs::{RemoteFs, RemotePath};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinSet;

use crate::auth::{Secret, Secrets};
use crate::config::PoolConfig;
use crate::error::{closed, fail, others_connecting};
use crate::ftp::{self, Hooks};
use crate::held::Held;
use crate::known_hosts::KnownHosts;
use crate::link::{self, Opened};
use crate::plan::{Plan, plan};
use crate::questions::{Question, Questions};
use crate::resolve::ssh_program;
use crate::runtime::{Owned, call};
use crate::site::{Fresh, Site, SiteKey};
use crate::suggestions;
use crate::terms::Terms;
use crate::verify::{Accepted, HostKeyPrompt, Policy};

/// The most servers connected at once.
pub const MAX_SITES: usize = 8;

/// How many connections are being set up at once; the others wait their turn.
const CONCURRENT_CONNECTS: usize = 2;

/// How long [`Pool::shut_down`] gives the connections to say goodbye, and then the runtime to stop.
const GOODBYES: Duration = Duration::from_millis(700);
const STOP: Duration = Duration::from_millis(200);

/// The servers the app is connected to, and the runtime that serves them.
///
/// Every method is blocking and none may be called from an async task: the app calls them from its own threads. A
/// connection has its own time limits (see [`Timeouts`](crate::Timeouts)), so a call never waits forever on a server that
/// does not answer.
pub struct Pool {
    shared: Arc<Shared>,
}

pub(crate) struct Shared {
    pub(crate) config: Arc<PoolConfig>,
    pub(crate) runtime: Owned,
    sites: Mutex<HashMap<SiteId, Held>>,
    pub(crate) next_site: AtomicU64,
    pub(crate) connecting: Arc<Semaphore>,
    /// What tests change in how a FTP site is made.
    pub(crate) hooks: Hooks,
    down: AtomicBool,
    /// The host keys the user accepted in this run.
    accepted: Arc<Accepted>,
    /// The last question asked about each server, so that an answer is only taken for what was asked.
    questions: Mutex<Questions<SiteKey>>,
}

impl Pool {
    /// A pool with no connections. Starts the runtime (two threads) and the closing of idle connections.
    pub fn new(config: PoolConfig) -> io::Result<Self> {
        let shared = Arc::new(Shared {
            config: Arc::new(config),
            runtime: Owned::new()?,
            sites: Mutex::new(HashMap::new()),
            next_site: AtomicU64::new(1),
            connecting: Arc::new(Semaphore::new(CONCURRENT_CONNECTS)),
            hooks: Hooks::new(),
            down: AtomicBool::new(false),
            accepted: Arc::default(),
            questions: Mutex::new(Questions::new()),
        });

        shared.runtime.handle().spawn(close_idle(Arc::downgrade(&shared)));

        Ok(Self { shared })
    }

    /// Connects to `target`, or says what is needed to: the `secret` is the user's answer to an earlier
    /// [`ConnectOutcome::SecretNeeded`], `None` the first time. It is used for what it was asked for and nothing else: a
    /// password goes to the server, a passphrase only opens a key file on this machine and is never sent.
    ///
    /// The `secret` must answer the question that was asked about this server last (its kind is the one asked for, or the
    /// `other` that was offered): `InvalidInput` for an answer with no question or to another one. A server (same user,
    /// host and port) that is connected already is not connected again: its site is returned, and a failure of its
    /// connection that was remembered is forgotten, so that the next call tries again. An
    /// unknown server key goes to `prompt`; a key that differs from `known_hosts` is refused with `PermissionDenied`.
    /// Other errors: `InvalidInput` (the target, a configuration OpenSSH cannot read, or a `~/.ssh/config` with no OpenSSH
    /// to read it, or a server that is open already under looser settings than this connect asks for: a stricter host key
    /// check, other `known_hosts` files, fewer ways of signing in), `Unsupported` (a host that `ssh_config` sends through
    /// a proxy or whose keys it has others judge, a configuration with no way of signing in that is supported, no SFTP),
    /// `TimedOut`, `ConnectionRefused`, `NotConnected` (unreachable), `PermissionDenied` (no way of signing in worked, the key was
    /// not trusted, or `ssh_config` forbids the question that was needed), `QuotaExceeded` (too many sites, or too many other connects still being set up to get a turn).
    ///
    /// A target whose protocol is FTPS or FTP is connected by the `ftp` module instead: no `ssh_config` or host key is
    /// involved, a user name is required, and the only secret asked for is the password. `PermissionDenied` is also a
    /// certificate the system does not trust (FTPS; nothing is sent to the server then), `Unsupported` a server that does not
    /// offer FTPS (it is never used in the clear instead), and `QuotaExceeded` a server that has no room for another
    /// connection.
    pub fn connect(
        &self,
        target: &ConnectTarget,
        secret: Option<Secret>,
        prompt: Arc<dyn HostKeyPrompt>,
    ) -> io::Result<ConnectOutcome> {
        let shared = &self.shared;

        shared.check_up()?;

        if target.protocol != RemoteProtocol::Sftp {
            return ftp::connect(shared, target, secret, None);
        }

        let plan = plan(&shared.config, target)?;

        let key = SiteKey::of(&plan.target);
        let terms = Terms::of(&plan);

        let kind = secret.as_ref().map(|secret| secret.kind);
        let known = shared.held_or_room(&key, kind, |held| match held {
            Held::Ssh(site) => site.accepts(&terms),
            Held::Ftp(_) | Held::Attached(_) => Ok(()),
        })?;

        if let Some(outcome) = known {
            return Ok(outcome);
        }

        let policy = Policy::Known {
            hosts: KnownHosts::load_all(&plan.known_hosts)?,
            path: plan.known_hosts.writable().map(Path::to_owned),
            hash: plan.hash_known_hosts,
            new_key: plan.new_key,
            prompt,
            accepted: Arc::clone(&shared.accepted),
        };
        let owned = Arc::clone(shared);
        let outcome = call(&shared.runtime.handle(), async move {
            owned.open_site(plan, terms, Secrets::of(secret), policy).await
        });

        shared.remember(key, outcome.as_ref().ok());

        outcome
    }

    /// The pool's shared state, for the parts of this crate that connect in their own way.
    pub(crate) fn shared(&self) -> &Arc<Shared> {
        &self.shared
    }

    /// Whether a site for `target` (the same user, host and port) is connected: [`Pool::connect`] would return it as it is,
    /// without signing in, so that no secret given to it is used. `false` for a target that cannot be planned.
    pub fn is_connected(&self, target: &ConnectTarget) -> bool {
        self.shared
            .key_of(target)
            .is_some_and(|key| self.shared.site_for(&key).is_some())
    }

    /// For tests that give a secret without going through the question first: takes it as the answer to a question for
    /// `kind` about `target`, unless that server has a question already.
    #[cfg(any(test, feature = "test-server"))]
    pub fn assume_asked(&self, target: &ConnectTarget, kind: SecretKind) {
        if let Some(key) = self.shared.key_of(target) {
            let mut questions = self.shared.questions();

            if questions.get(&key).is_none() {
                questions.ask(
                    key,
                    Question {
                        secret: kind,
                        other: None,
                    },
                );
            }
        }
    }

    /// For tests: trusts the certificate `der` (DER, as an FTPS server presents it or the authority that issued it) and
    /// nothing else, in place of the system's certificate store, for the FTPS sites connected from now on.
    #[cfg(any(test, feature = "test-server"))]
    pub fn trust_test_root(&self, der: &[u8]) {
        self.shared.hooks.trust(der);
    }

    /// For tests: FTP servers connected from now on are taken not to list the features `names` (`MLST`, `EPSV`, `UTF8`),
    /// whatever they say, so that the fallbacks (`LIST`, `PASV`) can be tried against a server that has them.
    #[cfg(any(test, feature = "test-server"))]
    pub fn hide_ftp_features(&self, names: &[&str]) {
        self.shared.hooks.hide(names);
    }

    /// For this crate's tests: the listings of FTP sites connected from now on may take at most `limits`, so that a test of
    /// the caps does not need a listing of the standard size.
    #[cfg(test)]
    pub(crate) fn limit_ftp_listing(&self, limits: crate::ftp::Limits) {
        self.shared.hooks.limit_listing(limits);
    }

    /// The calls a pane's listing makes on a connected site. `NotConnected` when the site is not (or no longer) there.
    pub fn fs(&self, site: SiteId) -> io::Result<Arc<dyn RemoteFs>> {
        self.shared.sites().get(&site).map(Held::fs).ok_or_else(closed)
    }

    /// Closes a site. Does not wait for the server: calls that are running on it end with `NotConnected`.
    pub fn disconnect(&self, site: SiteId) {
        let removed = self.shared.sites().remove(&site);

        if let Some(site) = removed {
            self.shared.runtime.handle().spawn(async move { site.close().await });
        }
    }

    /// The hosts `~/.ssh/config` names (plain `Host` names, as typed), for suggestions. Empty when there is no file, and
    /// when there is no OpenSSH (which is what reads the file when it is connected to: a host is not suggested that
    /// cannot be connected to).
    pub fn hosts(&self) -> Vec<SshHost> {
        if ssh_program(&self.shared.config).is_none() {
            return Vec::new();
        }

        suggestions::hosts(&self.shared.config.home)
    }

    /// Closes every connection and stops the runtime, in about a second at the most. Calls after it fail with
    /// `NotConnected`. Safe to call twice.
    pub fn shut_down(&self) {
        if self.shared.down.swap(true, Ordering::AcqRel) {
            return;
        }

        let sites: Vec<Held> = self.shared.sites().drain().map(|(_, site)| site).collect();

        // Their goodbyes go out together; a server that does not answer costs nothing past the limit.
        let _ = call(&self.shared.runtime.handle(), async move {
            let mut closing = JoinSet::new();

            for site in sites {
                closing.spawn(async move { site.close().await });
            }

            let _ = tokio::time::timeout(GOODBYES, async { while closing.join_next().await.is_some() {} }).await;

            Ok(())
        });

        self.shared.runtime.shut_down(STOP);
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        self.shut_down();
    }
}

impl Shared {
    pub(crate) fn check_up(&self) -> io::Result<()> {
        if self.down.load(Ordering::Acquire) {
            Err(closed())
        } else {
            Ok(())
        }
    }

    pub(crate) fn sites(&self) -> MutexGuard<'_, HashMap<SiteId, Held>> {
        self.sites.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(crate) fn questions(&self) -> MutexGuard<'_, Questions<SiteKey>> {
        self.questions.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// An answer (of `kind`) is only taken for the question that was asked about this server.
    pub(crate) fn check_answer(&self, key: &SiteKey, kind: Option<SecretKind>) -> io::Result<()> {
        let Some(kind) = kind else {
            return Ok(());
        };

        match self.questions().get(key) {
            Some(asked) if asked.takes(kind) => Ok(()),
            _ => Err(fail(
                io::ErrorKind::InvalidInput,
                "the answer does not match the question",
            )),
        }
    }

    /// Keeps what `outcome` asked about the server; a question is only forgotten when the server connected. A failed
    /// attempt (a timeout, a lost connection, a refused one) leaves it, so that the same answer can be given again.
    pub(crate) fn remember(&self, key: SiteKey, outcome: Option<&ConnectOutcome>) {
        let mut questions = self.questions();

        match outcome {
            Some(&ConnectOutcome::SecretNeeded { secret, other, .. }) => {
                questions.ask(key, Question { secret, other });
            }
            Some(ConnectOutcome::Connected { .. }) => questions.forget(&key),
            None => {}
        }
    }

    /// Starts a connect to the server of `key`. A site that is connected already is answered with its outcome, once
    /// `accepts` agrees to it (the user asked to connect, so its failure is forgiven and its question forgotten). For a
    /// new one, the answer (of `kind`) must be for the question that was asked, and the pool may not be full.
    pub(crate) fn held_or_room(
        &self,
        key: &SiteKey,
        kind: Option<SecretKind>,
        accepts: impl FnOnce(&Held) -> io::Result<()>,
    ) -> io::Result<Option<ConnectOutcome>> {
        if let Some(held) = self.site_for(key) {
            accepts(&held)?;
            held.forgive();
            self.questions().forget(key);

            return Ok(Some(held.outcome()));
        }

        self.check_answer(key, kind)?;

        if self.sites().len() >= MAX_SITES {
            return Err(too_many());
        }

        Ok(None)
    }

    pub(crate) fn site_for(&self, key: &SiteKey) -> Option<Held> {
        self.sites().values().find(|site| site.key() == key).cloned()
    }

    /// Who a target would be as a site, or `None` for one that cannot be planned (or checked, for FTP).
    fn key_of(&self, target: &ConnectTarget) -> Option<SiteKey> {
        if target.protocol == RemoteProtocol::Sftp {
            plan(&self.config, target).ok().map(|plan| SiteKey::of(&plan.target))
        } else {
            ftp::check(target).ok().map(|target| SiteKey::ftp(&target))
        }
    }

    /// Puts a site that was just connected in the pool: unless a connect to the same server was first, or the pool has
    /// filled meanwhile (the site is then closed). Returns the site that holds the server now.
    pub(crate) async fn admit(&self, site: Held) -> io::Result<Held> {
        let existing = {
            let mut sites = self.sites();

            match sites.values().find(|other| other.key() == site.key()).cloned() {
                Some(other) => Some(Ok(other)),
                None if sites.len() >= MAX_SITES => Some(Err(too_many())),
                None => {
                    sites.insert(site.id(), site.clone());

                    None
                }
            }
        };

        match existing {
            None => Ok(site),
            Some(found) => {
                site.close().await;

                found
            }
        }
    }

    async fn open_site(
        &self,
        plan: Plan,
        terms: Terms,
        secrets: Secrets,
        policy: Policy,
    ) -> io::Result<ConnectOutcome> {
        let _turn = wait_turn(Arc::clone(&self.connecting), self.config.timeouts.handshake).await?;

        let (link, home) = match link::open(&self.config, &plan.target, policy, &secrets).await? {
            Opened::Secret {
                kind,
                wrong,
                other,
                reason,
            } => {
                return Ok(ConnectOutcome::SecretNeeded {
                    secret: kind,
                    wrong,
                    other,
                    reason,
                });
            }
            Opened::Open { link, home } => (link, home),
        };
        let home = RemotePath::new(&home).map_or_else(|_| "/".to_owned(), |path| path.to_string());
        let site = Arc::new(Site::new(
            Fresh {
                id: SiteId(self.next_site.fetch_add(1, Ordering::Relaxed)),
                label: plan.label,
                home,
                target: plan.target,
                secrets,
                terms: terms.clone(),
                link,
            },
            Arc::clone(&self.config),
            self.runtime.handle(),
        ));

        let held = self.admit(Held::Ssh(site)).await?;

        if let Held::Ssh(other) = &held {
            other.accepts(&terms)?;
        }

        Ok(held.outcome())
    }
}

/// Waits for a place among the connects that are being set up at once, for as long as a connect may take at the most (each
/// of those ahead is over by then, one way or the other), so that a stuck one cannot hold up all that follow. When the
/// wait ends first the others are busy, not slow: `QuotaExceeded` with its own text (see [`others_connecting`]), not a
/// server that did not answer.
pub(crate) async fn wait_turn(connecting: Arc<Semaphore>, wait: Duration) -> io::Result<OwnedSemaphorePermit> {
    match tokio::time::timeout(wait, connecting.acquire_owned()).await {
        Ok(permit) => permit.map_err(|_| closed()),
        Err(_) => Err(others_connecting()),
    }
}

pub(crate) fn too_many() -> io::Error {
    fail(
        io::ErrorKind::QuotaExceeded,
        "too many servers are connected; disconnect one first",
    )
}

/// Closes the connection of a site that is not used for a while. Ends when the pool is gone.
async fn close_idle(shared: Weak<Shared>) {
    loop {
        let Some(pool) = shared.upgrade() else {
            return;
        };
        let idle = pool.config.timeouts.idle;
        let sites: Vec<Held> = pool.sites().values().cloned().collect();

        drop(pool);

        for site in sites {
            site.close_if_idle(idle).await;
        }

        tokio::time::sleep((idle / 4).clamp(Duration::from_millis(50), Duration::from_secs(30))).await;
    }
}
