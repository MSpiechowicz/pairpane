//! Browsing and reading the folders of a paired device: two services on the loopback address, one that shares and one
//! that browses it through a [`DeviceSite`].

use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use pairpane_core::model::{ShareAccess, SharingChange, SiteId};
use pairpane_core::vfs::{RemoteEntry, RemoteFs, RemoteKind, RemotePath, RemoteReader};
use pretty_assertions::assert_eq;
use tempfile::TempDir;

use super::tests::Node;
use crate::files::DeviceSite;

/// An owner that shares folders and a viewer that is paired with it and browses them.
pub(super) struct Rig {
    pub(super) owner: Node,
    pub(super) viewer: Node,
    pub(super) site: Arc<DeviceSite>,
    /// Holds the folders below; the Inbox is not made.
    pub(super) area: TempDir,
    pub(super) inbox: PathBuf,
    pub(super) home: PathBuf,
    /// A folder that is made, and not shared until [`Rig::share`].
    pub(super) shared: PathBuf,
}

impl Rig {
    pub(super) async fn new() -> Self {
        Self::build(false, false).await
    }

    /// A rig whose owner keeps its data folder (the sharing file, the device list) inside its home folder.
    pub(super) async fn with_data_in_home() -> Self {
        Self::build(true, false).await
    }

    /// A rig whose owner has the root of the disk for a home folder.
    #[cfg(unix)]
    pub(super) async fn with_home_at_root() -> Self {
        Self::build(false, true).await
    }

    async fn build(data_in_home: bool, home_is_root: bool) -> Self {
        let area = TempDir::new().unwrap();
        let (inbox, home, shared) = (
            area.path().join("inbox"),
            area.path().join("home"),
            area.path().join("Photos"),
        );
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&shared).unwrap();

        let data = if data_in_home {
            TempDir::new_in(&home).unwrap()
        } else {
            TempDir::new().unwrap()
        };
        let (own_inbox, own_home) = (
            inbox.clone(),
            if home_is_root { PathBuf::from("/") } else { home.clone() },
        );
        let owner = Node::start_in(data, "owner", move |config| {
            config.default_inbox = Some(own_inbox);
            config.home_dir = Some(own_home);
        })
        .await;
        let viewer = Node::start("viewer").await;
        owner.pair_with(&viewer).await;
        let site = viewer
            .link
            .device_site(owner.id(), SiteId(7), "the owner".to_owned())
            .unwrap();

        Self {
            owner,
            viewer,
            site,
            area,
            inbox,
            home,
            shared,
        }
    }

    pub(super) fn fs(&self) -> Arc<dyn RemoteFs> {
        self.site.fs()
    }

    /// Shares the `Photos` folder with the viewer and lets it browse the shared folders.
    pub(super) fn share(&self) {
        self.owner
            .link
            .add_share(&self.viewer.id(), &self.shared, false)
            .unwrap();
        self.set_access(ShareAccess::Folders);
    }

    pub(super) fn set_access(&self, access: ShareAccess) {
        self.owner
            .link
            .set_sharing(&self.viewer.id(), SharingChange::Access { access })
            .unwrap();
    }
}

pub(super) async fn on_thread<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    tokio::task::spawn_blocking(work).await.unwrap()
}

pub(super) fn path(text: &str) -> RemotePath {
    RemotePath::new(text).unwrap()
}

pub(super) fn read_all(reader: &mut dyn RemoteReader) -> io::Result<Vec<u8>> {
    let never = AtomicBool::new(false);
    let (mut all, mut buf) = (Vec::new(), vec![0u8; 100_000]);

    loop {
        match reader.read(&mut buf, &never)? {
            0 => return Ok(all),
            count => all.extend_from_slice(&buf[..count]),
        }
    }
}

fn sorted_names(mut entries: Vec<RemoteEntry>) -> Vec<String> {
    entries.sort_by(|a, b| a.name.cmp(&b.name));

    entries.into_iter().map(|entry| entry.name).collect()
}

pub(super) async fn list(fs: &Arc<dyn RemoteFs>, at: &str) -> io::Result<Vec<RemoteEntry>> {
    let fs = Arc::clone(fs);
    let at = at.to_owned();

    on_thread(move || fs.read_dir(&path(&at), &AtomicBool::new(false))).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fresh_pairing_lists_the_inbox_only() {
    let rig = Rig::new().await;

    let top = list(&rig.fs(), "/").await.unwrap();

    assert_eq!(top.len(), 1);
    assert_eq!((top[0].name.as_str(), top[0].meta.kind), ("Inbox", RemoteKind::Dir));
    assert_eq!(
        rig.owner.link.sharing(&rig.viewer.id()).unwrap().access,
        ShareAccess::Inbox
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_inbox_is_an_empty_folder_that_is_not_made() {
    let rig = Rig::new().await;
    let fs = rig.fs();

    let inbox = list(&fs, "/Inbox").await;
    let below = list(&fs, "/Inbox/nothing").await;
    let site = Arc::clone(&fs);
    let meta = on_thread(move || site.stat(&path("/Inbox"))).await.unwrap();

    assert_eq!(inbox.unwrap(), vec![]);
    assert_eq!(below.unwrap_err().kind(), io::ErrorKind::NotFound);
    assert_eq!(meta.unwrap().kind, RemoteKind::Dir);
    assert!(!rig.inbox.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_inbox_that_is_there_is_listed() {
    let rig = Rig::new().await;
    fs::create_dir_all(&rig.inbox).unwrap();
    fs::write(rig.inbox.join("hello.txt"), b"hi").unwrap();

    let entries = list(&rig.fs(), "/Inbox").await.unwrap();

    assert_eq!(sorted_names(entries), ["hello.txt"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shared_folder_lists_and_reads_as_it_is() {
    let rig = Rig::new().await;
    let content: Vec<u8> = (0..700_000u32).map(|i| (i % 251) as u8).collect();
    fs::write(rig.shared.join("big.bin"), &content).unwrap();
    fs::write(rig.shared.join("empty"), b"").unwrap();
    fs::create_dir(rig.shared.join("sub")).unwrap();
    rig.share();
    let fs = rig.fs();

    let top = sorted_names(list(&fs, "/").await.unwrap());
    let entries = list(&fs, "/Photos").await.unwrap();
    let (site, reading) = (Arc::clone(&fs), Arc::clone(&fs));
    let (meta, sub, read) = on_thread(move || {
        let meta = site.lstat(&path("/Photos/big.bin"));
        let sub = site.lstat(&path("/Photos/sub"));
        let mut reader = reading.open_read(&path("/Photos/big.bin")).unwrap();
        let bytes = read_all(&mut *reader);

        (meta, sub, (bytes, reader.meta()))
    })
    .await;

    assert_eq!(top, ["Inbox", "Photos"]);
    assert_eq!(sorted_names(entries), ["big.bin", "empty", "sub"]);
    let meta = meta.unwrap().unwrap();
    assert_eq!((meta.kind, meta.size), (RemoteKind::File, 700_000));
    assert_eq!(sub.unwrap().unwrap().kind, RemoteKind::Dir);
    assert!(meta.modified_ms.is_some_and(|ms| ms > 1_600_000_000_000));
    assert_eq!(read.0.unwrap(), content);
    assert_eq!(read.1.unwrap(), meta);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_of_many_entries_comes_in_pages() {
    let rig = Rig::new().await;
    for index in 0..1300 {
        fs::write(rig.shared.join(format!("file-{index:04}")), b"").unwrap();
    }
    rig.share();

    let entries = list(&rig.fs(), "/Photos").await.unwrap();

    assert_eq!(entries.len(), 1300);
}

#[tokio::test(flavor = "multi_thread")]
async fn things_that_are_not_there_or_not_of_that_kind_are_told_by_kind() {
    let rig = Rig::new().await;
    fs::write(rig.shared.join("a.txt"), b"a").unwrap();
    fs::create_dir(rig.shared.join("dir")).unwrap();
    rig.share();
    let fs = rig.fs();

    let unknown_root = list(&fs, "/Elsewhere").await;
    let file_as_folder = list(&fs, "/Photos/a.txt").await;
    let missing = list(&fs, "/Photos/missing").await;
    let site = Arc::clone(&fs);
    let (absent, folder_as_file, top_as_file) = on_thread(move || {
        (
            site.stat(&path("/Photos/missing")),
            site.open_read(&path("/Photos/dir")).err().map(|error| error.kind()),
            site.open_read(&path("/Photos")).err().map(|error| error.kind()),
        )
    })
    .await;

    assert_eq!(unknown_root.unwrap_err().kind(), io::ErrorKind::NotFound);
    assert_eq!(file_as_folder.unwrap_err().kind(), io::ErrorKind::NotADirectory);
    assert_eq!(missing.unwrap_err().kind(), io::ErrorKind::NotFound);
    assert_eq!(absent.unwrap(), None);
    assert_eq!(folder_as_file, Some(io::ErrorKind::InvalidInput));
    assert_eq!(top_as_file, Some(io::ErrorKind::InvalidInput));
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn links_below_a_share_are_shown_and_never_followed() {
    use std::os::unix::fs::symlink;

    let rig = Rig::new().await;
    let outside = rig.area.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("secret.txt"), b"secret").unwrap();
    fs::create_dir(rig.shared.join("real")).unwrap();
    fs::write(rig.shared.join("real/inner.txt"), b"inner").unwrap();
    symlink(&outside, rig.shared.join("out_link")).unwrap();
    symlink(outside.join("secret.txt"), rig.shared.join("file_link")).unwrap();
    symlink(rig.shared.join("real"), rig.shared.join("to_real")).unwrap();
    rig.share();
    let fs = rig.fs();

    let entries = list(&fs, "/Photos").await.unwrap();
    let site = Arc::clone(&fs);
    let outcome = on_thread(move || {
        let kind = |error: io::Error| error.kind();

        (
            site.stat(&path("/Photos/file_link")),
            site.lstat(&path("/Photos/file_link")),
            site.stat(&path("/Photos/out_link")),
            site.open_read(&path("/Photos/file_link")).err().map(kind),
            site.read_dir(&path("/Photos/out_link"), &AtomicBool::new(false))
                .err()
                .map(kind),
            site.lstat(&path("/Photos/out_link/secret.txt")).err().map(kind),
            site.open_read(&path("/Photos/out_link/secret.txt")).err().map(kind),
            site.open_read(&path("/Photos/to_real/inner.txt")).err().map(kind),
            site.read_dir(&path("/Photos/to_real"), &AtomicBool::new(false))
                .err()
                .map(kind),
        )
    })
    .await;

    let kinds: Vec<(String, RemoteKind)> = {
        let mut kinds: Vec<_> = entries
            .iter()
            .map(|entry| (entry.name.clone(), entry.meta.kind))
            .collect();
        kinds.sort_by(|a, b| a.0.cmp(&b.0));
        kinds
    };
    assert_eq!(
        kinds,
        [
            ("file_link".to_owned(), RemoteKind::Link),
            ("out_link".to_owned(), RemoteKind::Link),
            ("real".to_owned(), RemoteKind::Dir),
            ("to_real".to_owned(), RemoteKind::Link),
        ]
    );
    let refused = Some(io::ErrorKind::InvalidInput);
    assert_eq!(outcome.0.unwrap(), None);
    assert_eq!(outcome.1.unwrap().unwrap().kind, RemoteKind::Link);
    assert_eq!(outcome.2.unwrap(), None);
    assert_eq!(
        (outcome.3, outcome.4, outcome.5, outcome.6, outcome.7, outcome.8),
        (refused, refused, refused, refused, refused, refused)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn full_access_shows_home_and_the_disk_in_place_of_the_named_folders() {
    let rig = Rig::new().await;
    fs::write(rig.home.join("diary.txt"), b"dear diary").unwrap();
    rig.share();
    rig.set_access(ShareAccess::Full);
    let fs = rig.fs();

    let top = sorted_names(list(&fs, "/").await.unwrap());
    let home = sorted_names(list(&fs, "/Home").await.unwrap());
    let named = list(&fs, "/Photos").await;

    #[cfg(unix)]
    {
        assert_eq!(top, ["Computer", "Home", "Inbox"]);
        let site = Arc::clone(&fs);
        let root = on_thread(move || site.stat(&path("/Computer"))).await.unwrap().unwrap();
        assert_eq!(root.kind, RemoteKind::Dir);
        // Below "Computer" no link is followed, so the way there is the real one (macOS keeps the temporary folders
        // below `/var`, a link to `/private/var`).
        let real = rig.area.path().canonicalize().unwrap();
        let tmp = real.strip_prefix("/").unwrap().to_str().unwrap().to_owned();
        let deep = list(&fs, &format!("/Computer/{tmp}/home")).await.unwrap();
        assert_eq!(sorted_names(deep), ["diary.txt"]);
    }
    #[cfg(not(unix))]
    assert!(top.iter().any(|name| name == "Home"), "{top:?}");
    assert_eq!(home, ["diary.txt"]);
    assert_eq!(named.unwrap_err().kind(), io::ErrorKind::NotFound);
}

#[tokio::test(flavor = "multi_thread")]
async fn narrowing_what_is_shared_takes_effect_on_the_next_request() {
    let rig = Rig::new().await;
    fs::write(rig.shared.join("a.txt"), b"a").unwrap();
    rig.share();
    let fs = rig.fs();
    assert_eq!(sorted_names(list(&fs, "/Photos").await.unwrap()), ["a.txt"]);

    rig.set_access(ShareAccess::Inbox);
    let after_access = list(&fs, "/Photos").await;
    rig.set_access(ShareAccess::Folders);
    assert_eq!(sorted_names(list(&fs, "/Photos").await.unwrap()), ["a.txt"]);
    rig.owner
        .link
        .set_sharing(
            &rig.viewer.id(),
            SharingChange::Remove {
                name: "Photos".to_owned(),
            },
        )
        .unwrap();
    let after_remove = list(&fs, "/Photos").await;

    assert_eq!(after_access.unwrap_err().kind(), io::ErrorKind::NotFound);
    assert_eq!(after_remove.unwrap_err().kind(), io::ErrorKind::NotFound);
}

#[tokio::test(flavor = "multi_thread")]
async fn revoking_stops_a_read_that_is_under_way() {
    let rig = Rig::new().await;
    let size = 16 << 20;
    fs::write(rig.shared.join("big.bin"), vec![7u8; size]).unwrap();
    rig.share();
    let site = rig.fs();

    let (mut reader, first_count) = on_thread(move || {
        let mut reader = site.open_read(&path("/Photos/big.bin")).unwrap();
        let mut buf = vec![0u8; 50_000];
        let count = reader.read(&mut buf, &AtomicBool::new(false)).unwrap();

        (reader, count)
    })
    .await;
    rig.set_access(ShareAccess::Inbox);

    let rest = on_thread(move || read_all(&mut *reader)).await;

    assert!(first_count > 0);
    assert_eq!(rest.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_site_says_what_it_cannot_do_without_asking() {
    let rig = Rig::new().await;
    let fs = rig.fs();

    assert_eq!((fs.site(), fs.label()), (SiteId(7), "the owner"));
    assert!(!fs.can_move());
    assert_eq!(
        fs.move_refusal(),
        "Files are copied from a paired device, not moved, for now."
    );
    assert_eq!(fs.refuses_changes(), Some("A paired device does not take changes yet."));
    assert_eq!(
        fs.read_link(&path("/Inbox/x")).unwrap_err().kind(),
        io::ErrorKind::Unsupported
    );
    assert_eq!(
        fs.realpath(&path("/Inbox")).unwrap_err().kind(),
        io::ErrorKind::Unsupported
    );
    assert_eq!(
        fs.remove_file(&path("/Inbox/x")).unwrap_err().kind(),
        io::ErrorKind::Unsupported
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_that_was_closed_is_made_again_and_a_closed_site_stays_closed() {
    let rig = Rig::new().await;
    let fs = rig.fs();
    assert!(list(&fs, "/").await.is_ok());

    rig.site.close_if_idle(Duration::ZERO);
    let again = list(&fs, "/").await;
    let site = Arc::clone(&rig.site);
    let checked = on_thread(move || site.check()).await;
    rig.site.close();
    let after = list(&fs, "/").await;

    assert!(again.is_ok());
    assert!(checked.is_ok());
    assert_eq!(after.unwrap_err().kind(), io::ErrorKind::NotConnected);
}

#[tokio::test(flavor = "multi_thread")]
async fn many_requests_at_once_are_all_answered() {
    let rig = Rig::new().await;
    fs::write(rig.shared.join("a.txt"), b"a").unwrap();
    rig.share();
    let fs = rig.fs();

    let calls: Vec<_> = (0..20)
        .map(|_| {
            let fs = Arc::clone(&fs);

            tokio::task::spawn_blocking(move || fs.read_dir(&path("/Photos"), &AtomicBool::new(false)))
        })
        .collect();

    for call in calls {
        assert_eq!(call.await.unwrap().unwrap().len(), 1);
    }
}
