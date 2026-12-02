//! Sites that another crate runs, held in the [`Pool`] beside the SFTP and FTP ones: a paired device is one. The pool knows
//! only [`Attached`]; what it connects to, and how, is the other crate's business (this one does not depend on it).

use std::io;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use pairpane_core::model::{ConnectOutcome, SiteId};
use pairpane_core::vfs::RemoteFs;

use crate::held::Held;
use crate::pool::{MAX_SITES, Pool, too_many};
use crate::site::SiteKey;

/// What a site that another crate runs is to the pool.
pub trait Attached: Send + Sync {
    /// The calls a pane's listing makes on the site. The pool asks for it on every call that reaches the site, so it
    /// should be cheap (a handle onto the connection).
    fn fs(&self) -> Arc<dyn RemoteFs>;

    /// Closes the connection, for good: called when the site is disconnected and when the pool shuts down. It must not
    /// block for long.
    fn close(&self);

    /// Closes the connection when it was not used for `idle`; the next call opens it again. Called regularly; it must not
    /// block for long.
    fn close_if_idle(&self, idle: Duration);
}

/// An attached site in the pool: who it is, and what runs it.
pub(crate) struct AttachedSite {
    pub(crate) id: SiteId,
    pub(crate) key: SiteKey,
    label: String,
    pub(crate) inner: Arc<dyn Attached>,
}

impl AttachedSite {
    pub(crate) fn outcome(&self) -> ConnectOutcome {
        ConnectOutcome::Connected {
            site: self.id,
            label: self.label.clone(),
            home: "/".to_owned(),
        }
    }
}

impl Pool {
    /// Adds a site that another crate runs, under `key` (the caller's own name for what it is: `device:<node id>`). A site
    /// held under that `key` already is returned as it is and `make` is not called. Otherwise `make` is given the id of the
    /// new site (the one its [`RemoteFs::site`] must answer with) and makes it; the site counts toward [`MAX_SITES`] as
    /// any other, and is closed with [`Pool::disconnect`], on idle and on [`Pool::shut_down`].
    ///
    /// The outcome is `Connected` with `label` and the home folder `/`. `make` runs while the pool is locked, so it must be
    /// quick (build the handle, do not connect) and must not call the pool. Errors: `QuotaExceeded` (too many sites),
    /// `NotConnected` (the pool is shut down), and what `make` returns.
    pub fn attach(
        &self,
        key: &str,
        label: &str,
        make: impl FnOnce(SiteId) -> io::Result<Arc<dyn Attached>>,
    ) -> io::Result<ConnectOutcome> {
        let shared = self.shared();
        let key = SiteKey::attached(key);
        let mut sites = shared.sites();

        // Checked with the sites locked, so that a shut down that began cannot miss the site added now.
        shared.check_up()?;

        if let Some(held) = sites.values().find(|held| held.key() == &key) {
            return Ok(held.outcome());
        }

        if sites.len() >= MAX_SITES {
            return Err(too_many());
        }

        let id = SiteId(shared.next_site.fetch_add(1, Ordering::Relaxed));
        let site = Arc::new(AttachedSite {
            id,
            key,
            label: label.to_owned(),
            inner: make(id)?,
        });
        let outcome = site.outcome();

        sites.insert(id, Held::Attached(site));

        Ok(outcome)
    }

    /// The site held under `key` (see [`Pool::attach`]), if there is one.
    pub fn attached_site(&self, key: &str) -> Option<SiteId> {
        let key = SiteKey::attached(key);

        self.shared().site_for(&key).map(|held| held.id())
    }
}
