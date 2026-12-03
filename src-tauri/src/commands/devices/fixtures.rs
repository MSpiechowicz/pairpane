//! Two devices paired in this process, for the tests of the commands that browse and share: `app` is the app's own link
//! (the one the Devices screen drives, held in a [`LinkService`]) with the remote state of its panes, and `peer` is another
//! device on the loopback address that the app browses. Pairing is both ways, so what the app shares with the peer is set on
//! the app's link and what the peer shares with the app on the peer's.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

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
    pub(in crate::commands) peer: Arc<Link>,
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
        let peer = Arc::new(block_on(Link::start(config, stores)).expect("started"));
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

    /// The peer lets the app browse the folders it shares, and shares `Photos` read-only.
    pub(in crate::commands) fn peer_shares_photos(&self) {
        self.peer_shares_photos_as(false);
    }

    /// The same, with `Photos` that the app may change.
    pub(in crate::commands) fn peer_shares_photos_writable(&self) {
        self.peer_shares_photos_as(true);
    }

    fn peer_shares_photos_as(&self, writable: bool) {
        let app = self.app_id();

        self.peer.add_share(&app, &self.photos, writable).expect("shared");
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
    pub(in crate::commands) inbox: Option<PathBuf>,
    pub(in crate::commands) full: bool,
    pub(in crate::commands) writing: bool,
    /// Whether a folder that has files in it may be the Inbox.
    pub(in crate::commands) inbox_allowed: bool,
    pub(in crate::commands) pickers: AtomicUsize,
    pub(in crate::commands) inbox_pickers: AtomicUsize,
    /// How many questions were asked about a folder with files in it as the Inbox.
    pub(in crate::commands) inbox_questions: AtomicUsize,
    pub(in crate::commands) questions: AtomicUsize,
    pub(in crate::commands) writing_questions: AtomicUsize,
    /// How many of the questions about writing warned that the folder holds the app's data folder.
    pub(in crate::commands) data_warnings: AtomicUsize,
    /// The app's data folder, as the fake dialogs report it.
    data_dir: Mutex<Option<PathBuf>>,
    /// What happens while a question about writing is open (the page, meanwhile, acts).
    while_asked: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
}

impl Answers {
    /// Answers that give full access when `full`, and never let a device write.
    pub(in crate::commands) fn new(folder: Option<PathBuf>, full: bool) -> Arc<Self> {
        Self::of(folder, full, false)
    }

    /// Answers that give full access when `full` and let a device write when `writing`.
    pub(in crate::commands) fn of(folder: Option<PathBuf>, full: bool, writing: bool) -> Arc<Self> {
        Self::picking(folder, None, full, writing)
    }

    /// Answers of a picker of the Inbox that picks `inbox` (none: it is cancelled).
    pub(in crate::commands) fn picking_inbox(inbox: Option<PathBuf>) -> Arc<Self> {
        Self::picking(None, inbox, false, false)
    }

    /// Answers of a picker of the Inbox that picks `inbox`, and of the question about a folder with files in it, which
    /// `allowed` says yes or no to.
    pub(in crate::commands) fn picking_inbox_asked(inbox: PathBuf, allowed: bool) -> Arc<Self> {
        Arc::new(Self {
            inbox_allowed: allowed,
            ..Arc::into_inner(Self::picking_inbox(Some(inbox))).expect("one owner")
        })
    }

    fn picking(folder: Option<PathBuf>, inbox: Option<PathBuf>, full: bool, writing: bool) -> Arc<Self> {
        Arc::new(Self {
            folder,
            inbox,
            full,
            writing,
            inbox_allowed: true,
            pickers: AtomicUsize::new(0),
            inbox_pickers: AtomicUsize::new(0),
            inbox_questions: AtomicUsize::new(0),
            questions: AtomicUsize::new(0),
            writing_questions: AtomicUsize::new(0),
            data_warnings: AtomicUsize::new(0),
            data_dir: Mutex::new(None),
            while_asked: Mutex::new(None),
        })
    }

    /// Says that the app's data folder is `dir`.
    pub(in crate::commands) fn with_data_dir(&self, dir: PathBuf) {
        *self.data_dir.lock().unwrap_or_else(PoisonError::into_inner) = Some(dir);
    }

    /// Runs `act` while a question about writing is open.
    pub(in crate::commands) fn while_asked(&self, act: impl Fn() + Send + Sync + 'static) {
        *self.while_asked.lock().unwrap_or_else(PoisonError::into_inner) = Some(Box::new(act));
    }
}

impl Prompts for Answers {
    fn pick_folder(&self) -> Option<PathBuf> {
        self.pickers.fetch_add(1, Ordering::SeqCst);

        self.folder.clone()
    }

    fn pick_inbox(&self) -> Option<PathBuf> {
        self.inbox_pickers.fetch_add(1, Ordering::SeqCst);

        self.inbox.clone()
    }

    fn allow_inbox(&self, _folder: &str) -> bool {
        self.inbox_questions.fetch_add(1, Ordering::SeqCst);

        self.inbox_allowed
    }

    fn allow_full_access(&self, name: &str) -> bool {
        assert_eq!(name, PEER_NAME);
        self.questions.fetch_add(1, Ordering::SeqCst);

        self.full
    }

    fn allow_writing(&self, device: &str, _folder: &str, holds_app_data: bool) -> bool {
        assert_eq!(device, PEER_NAME);
        self.writing_questions.fetch_add(1, Ordering::SeqCst);
        if holds_app_data {
            self.data_warnings.fetch_add(1, Ordering::SeqCst);
        }
        if let Some(act) = &*self.while_asked.lock().unwrap_or_else(PoisonError::into_inner) {
            act();
        }

        self.writing
    }

    fn app_data_dir(&self) -> Option<PathBuf> {
        self.data_dir.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}
