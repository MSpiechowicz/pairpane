//! A site the pool holds: an SSH site (SFTP), an FTP site (FTPS and plain FTP), or a site that another crate runs (a paired
//! device). The pool asks the same of all; what differs is what a connection is.

use std::sync::Arc;
use std::time::Duration;

use pairpane_core::model::{ConnectOutcome, SiteId};
use pairpane_core::vfs::RemoteFs;

use crate::attached::AttachedSite;
use crate::ftp::{FtpFs, FtpSite};
use crate::sftp::SftpFs;
use crate::site::{Site, SiteKey};

/// The `site` and `label` of a [`RemoteFs`] whose `site` field is a site of the pool (an `id` and a `label`).
macro_rules! site_identity {
    () => {
        fn site(&self) -> pairpane_core::model::SiteId {
            self.site.id
        }

        fn label(&self) -> &str {
            &self.site.label
        }
    };
}

pub(crate) use site_identity;

/// A connected site of the pool.
#[derive(Clone)]
pub(crate) enum Held {
    Ssh(Arc<Site>),
    Ftp(Arc<FtpSite>),
    Attached(Arc<AttachedSite>),
}

impl Held {
    pub(crate) fn id(&self) -> SiteId {
        match self {
            Self::Ssh(site) => site.id,
            Self::Ftp(site) => site.id,
            Self::Attached(site) => site.id,
        }
    }

    pub(crate) fn key(&self) -> &SiteKey {
        match self {
            Self::Ssh(site) => &site.key,
            Self::Ftp(site) => &site.key,
            Self::Attached(site) => &site.key,
        }
    }

    pub(crate) fn outcome(&self) -> ConnectOutcome {
        match self {
            Self::Ssh(site) => site.outcome(),
            Self::Ftp(site) => site.outcome(),
            Self::Attached(site) => site.outcome(),
        }
    }

    /// The calls a pane's listing makes on the site.
    pub(crate) fn fs(&self) -> Arc<dyn RemoteFs> {
        match self {
            Self::Ssh(site) => Arc::new(SftpFs::new(Arc::clone(site))),
            Self::Ftp(site) => Arc::new(FtpFs::new(Arc::clone(site))),
            Self::Attached(site) => site.inner.fs(),
        }
    }

    /// Forgets that opening a connection failed, so that the next call tries it (the user asked to connect).
    pub(crate) fn forgive(&self) {
        match self {
            Self::Ssh(site) => site.forgive(),
            Self::Ftp(site) => site.forgive(),
            // It reconnects by itself on the next call: there is no failure to forgive.
            Self::Attached(_) => {}
        }
    }

    /// Closes the site for good.
    pub(crate) async fn close(&self) {
        match self {
            Self::Ssh(site) => site.close().await,
            Self::Ftp(site) => site.close().await,
            Self::Attached(site) => site.inner.close(),
        }
    }

    /// Closes the connections that were not used for `idle`; they open again when used.
    pub(crate) async fn close_if_idle(&self, idle: Duration) {
        match self {
            Self::Ssh(site) => site.close_if_idle(idle).await,
            Self::Ftp(site) => site.close_if_idle(idle).await,
            Self::Attached(site) => site.inner.close_if_idle(idle),
        }
    }
}
