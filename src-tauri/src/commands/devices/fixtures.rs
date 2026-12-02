//! Two devices paired in this process, for the tests of the commands that browse and share: `app` is the app's own link
//! (the one the Devices screen drives, held in a [`LinkService`]) with the remote state of its panes, and `peer` is another
//! device on the loopback address that the app browses. Pairing is both ways, so what the app shares with the peer is set on
//! the app's link and what the peer shares with the app on the peer's.

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use pairpane_core::model::{ConnectOutcome, ShareAccess, SharingChange, SiteId};
use pairpane_link::{Discovery, KeyStores, Link, LinkConfig, MemoryStore, NodeId};
use tauri::async_runtime::block_on;
use tempfile::TempDir;

use super::LinkService;
use super::connect::connect;
use super::sharing::Prompts;
use crate::commands::remote::Remotes;
use crate::commands::remote::fixtures::pool_in;

/// The name the app gives itself, and the one it knows the peer by.
pub(in crate::commands) const PEER_NAME: &str = "Laptop";

/// The same service as the app's, on loopback and with the key in memory, so a test touches neither network nor keychain.
pub(super) fn loopback(dir: &std::path::Path, name: &str) -> (LinkConfig, KeyStores) {
    let mut config = LinkConfig::new(dir, name);
    (config.ports, config.loopback_only, config.discovery) = (vec![0], true, Discovery::Off);

    (config, KeyStores::single(MemoryStore::new()))
}

pub(in crate::commands) struct Rig {
    pub(in crate::commands) service: LinkService,
    pub(in crate::commands) app: Arc<Link>,
    pub(in crate::commands) peer: Link,
    pub(in crate::commands) remotes: Remotes,
    /// The peer's folders: `inbox` (not made), `home` and `Photos`, which holds `a.txt`.
    pub(in crate::commands) area: TempDir,
    pub(in crate::commands) photos: PathBuf,
    _dirs: Vec<TempDir>,
}

impl Rig {
    pub(in crate::commands) fn new() -> Self {
        let (app_dir, peer_dir, pool_home, area) = (
            tempfile::tempdir().expect("folder"),
            tempfile::tempdir().expect("folder"),
            tempfile::tempdir().expect("folder"),
            tempfile::tempdir().expect("folder"),
        );
        let photos = area.path().join("Photos");
        fs::create_dir_all(&photos).expect("folder");
        fs::create_dir_all(area.path().join("home")).expect("folder");
        fs::write(photos.join("a.txt"), b"hello from the device\n").expect("file");

        let service = LinkService::with_setup(Some(app_dir.path().to_owned()), "Desk".to_owned(), loopback);
        let (mut config, stores) = loopback(peer_dir.path(), PEER_NAME);
        config.default_inbox = Some(area.path().join("inbox"));
        config.home_dir = Some(area.path().join("home"));

        let app = block_on(service.ensure_started()).expect("started");
        let peer = block_on(Link::start(config, stores)).expect("started");
        let offer = block_on(async { peer.begin_pairing().expect("a code") });
        let target = peer.this_device().expect("a device").target();
        block_on(app.join(&offer.code, &target)).expect("paired");

        Self {
            service,
            app,
            peer,
            remotes: Remotes::with(pool_in(pool_home.path(), None)),
            area,
            photos,
            _dirs: vec![app_dir, peer_dir, pool_home],
        }
    }

    pub(in crate::commands) fn peer_id(&self) -> NodeId {
        self.peer.this_device().expect("a device").node_id
    }

    pub(in crate::commands) fn app_id(&self) -> NodeId {
        self.app.this_device().expect("a device").node_id
    }

    /// The peer lets the app browse the folders it shares, and shares `Photos`.
    pub(in crate::commands) fn peer_shares_photos(&self) {
        let app = self.app_id();

        self.peer.add_share(&app, &self.photos, false).expect("shared");
        self.peer
            .set_sharing(
                &app,
                SharingChange::Access {
                    access: ShareAccess::Folders,
                },
            )
            .expect("set");
    }

    /// `devices_connect` for the peer.
    pub(in crate::commands) fn connect(&self) -> crate::error::CommandResult<ConnectOutcome> {
        block_on(connect(Arc::clone(&self.app), &self.remotes, self.peer_id()))
    }

    /// The site of the peer, connected.
    pub(in crate::commands) fn site(&self) -> SiteId {
        match self.connect().expect("connected") {
            ConnectOutcome::Connected { site, .. } => site,
            other => panic!("expected a connection, got {other:?}"),
        }
    }
}

/// The dialogs, answered as told, with a count of the questions asked.
pub(in crate::commands) struct Answers {
    pub(in crate::commands) folder: Option<PathBuf>,
    pub(in crate::commands) full: bool,
    pub(in crate::commands) pickers: AtomicUsize,
    pub(in crate::commands) questions: AtomicUsize,
}

impl Answers {
    pub(in crate::commands) fn new(folder: Option<PathBuf>, full: bool) -> Arc<Self> {
        Arc::new(Self {
            folder,
            full,
            pickers: AtomicUsize::new(0),
            questions: AtomicUsize::new(0),
        })
    }
}

impl Prompts for Answers {
    fn pick_folder(&self) -> Option<PathBuf> {
        self.pickers.fetch_add(1, Ordering::SeqCst);

        self.folder.clone()
    }

    fn allow_full_access(&self, name: &str) -> bool {
        assert_eq!(name, PEER_NAME);
        self.questions.fetch_add(1, Ordering::SeqCst);

        self.full
    }
}
