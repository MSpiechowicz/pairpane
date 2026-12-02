//! Sites that another crate runs (a paired device), held in the pool beside the SFTP and FTP ones, through a fake that
//! counts what the pool asks of it.

use std::io::{self, ErrorKind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use pairpane_core::model::{ConnectOutcome, RemoteProtocol, SiteId};
use pairpane_core::vfs::{RemoteEntry, RemoteFs, RemoteMeta, RemotePath};
use pretty_assertions::assert_eq;

use super::ftp::{Client, Ftp, PASSWORD};
use super::quick;
use crate::test_server::ftp::FtpSettings;
use crate::{Attached, MAX_SITES, Timeouts};

/// What the pool did to the fake, counted.
#[derive(Default)]
struct Counts {
    closes: AtomicUsize,
    idles: AtomicUsize,
    last_idle: std::sync::Mutex<Option<Duration>>,
}

struct Fake {
    site: SiteId,
    counts: Arc<Counts>,
}

impl Attached for Fake {
    fn fs(&self) -> Arc<dyn RemoteFs> {
        Arc::new(FakeFs { site: self.site })
    }

    fn close(&self) {
        self.counts.closes.fetch_add(1, Ordering::SeqCst);
    }

    fn close_if_idle(&self, idle: Duration) {
        *self.counts.last_idle.lock().expect("idle") = Some(idle);
        self.counts.idles.fetch_add(1, Ordering::SeqCst);
    }
}

/// A site that the tests never ask for files: whatever it is asked, it does not do.
struct FakeFs {
    site: SiteId,
}

fn unsupported<T>() -> io::Result<T> {
    Err(io::Error::from(ErrorKind::Unsupported))
}

impl RemoteFs for FakeFs {
    fn site(&self) -> SiteId {
        self.site
    }

    fn label(&self) -> &str {
        "a device"
    }

    fn read_dir(&self, _dir: &RemotePath, _cancel: &AtomicBool) -> io::Result<Vec<RemoteEntry>> {
        unsupported()
    }

    fn stat(&self, _path: &RemotePath) -> io::Result<Option<RemoteMeta>> {
        unsupported()
    }

    fn read_link(&self, _path: &RemotePath) -> io::Result<String> {
        unsupported()
    }
}

fn attach(client: &Client, key: &str) -> (ConnectOutcome, Arc<Counts>) {
    let counts = Arc::new(Counts::default());
    let made = Arc::clone(&counts);
    let outcome = client
        .pool
        .attach(key, "a device", |site| {
            Ok(Arc::new(Fake { site, counts: made }) as Arc<dyn Attached>)
        })
        .expect("attached");

    (outcome, counts)
}

fn site_of(outcome: &ConnectOutcome) -> SiteId {
    match outcome {
        ConnectOutcome::Connected { site, .. } => *site,
        other => panic!("expected a connection, got {other:?}"),
    }
}

/// Waits for `done`, which what the pool does on its own runtime (a disconnect, an idle close) makes true.
fn eventually(what: &str, done: impl Fn() -> bool) {
    let start = Instant::now();

    while !done() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "timed out waiting for {what}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn an_attached_site_answers_with_its_label_and_the_root_and_its_files_are_the_pools() {
    let client = Client::new();
    let (outcome, _) = attach(&client, "device:aa");
    let site = site_of(&outcome);

    assert_eq!(
        outcome,
        ConnectOutcome::Connected {
            site,
            label: "a device".to_owned(),
            home: "/".to_owned(),
        }
    );
    assert_eq!(client.pool.attached_site("device:aa"), Some(site));
    assert_eq!(client.pool.attached_site("device:bb"), None);
    assert_eq!(client.pool.fs(site).expect("files").site(), site);
}

#[test]
fn ids_are_unique_and_do_not_meet_those_of_the_servers() {
    let ftp = Ftp::offered();
    let real = site_of(&ftp.connect(RemoteProtocol::Ftps, Some(PASSWORD)).expect("a server"));
    let (first, _) = attach(&ftp, "device:aa");
    let (second, _) = attach(&ftp, "device:bb");
    let ids = [real, site_of(&first), site_of(&second)];

    assert_ne!(ids[0], ids[1]);
    assert_ne!(ids[0], ids[2]);
    assert_ne!(ids[1], ids[2]);

    // The server still answers as itself.
    assert_eq!(ftp.pool.fs(real).expect("files").site(), real);
}

#[test]
fn the_same_key_is_the_same_site_and_is_not_made_again() {
    let client = Client::new();
    let (first, counts) = attach(&client, "device:aa");
    let made_again = AtomicBool::new(false);
    let second = client
        .pool
        .attach("device:aa", "another label", |_| {
            made_again.store(true, Ordering::SeqCst);

            Err(io::Error::from(ErrorKind::Other))
        })
        .expect("the same site");

    assert_eq!(second, first);
    assert!(!made_again.load(Ordering::SeqCst));
    assert_eq!(counts.closes.load(Ordering::SeqCst), 0);
}

#[test]
fn a_make_that_fails_leaves_no_site() {
    let client = Client::new();
    let error = client
        .pool
        .attach("device:aa", "a device", |_| {
            Err(io::Error::from(ErrorKind::PermissionDenied))
        })
        .map(|_| ())
        .expect_err("refused");

    assert_eq!(error.kind(), ErrorKind::PermissionDenied);
    assert_eq!(client.pool.attached_site("device:aa"), None);

    attach(&client, "device:aa");
}

#[test]
fn the_limit_of_sites_counts_every_kind() {
    let ftp = Ftp::offered();

    ftp.connect(RemoteProtocol::Ftps, Some(PASSWORD)).expect("a server");

    for index in 1..MAX_SITES {
        attach(&ftp, &format!("device:{index}"));
    }

    let error = ftp
        .pool
        .attach("device:extra", "a device", |site| {
            Ok(Arc::new(Fake {
                site,
                counts: Arc::default(),
            }) as Arc<dyn Attached>)
        })
        .map(|_| ())
        .expect_err("full");

    assert_eq!(error.kind(), ErrorKind::QuotaExceeded);
    assert_eq!(ftp.pool.attached_site("device:extra"), None);

    // A site that is held already is still answered; a server needs room as well.
    attach(&ftp, "device:1");

    let other = Client::target(RemoteProtocol::Ftp, ftp.server.port());
    let error = ftp.connect_target(&other, Some(PASSWORD)).expect_err("full");

    assert_eq!(error.kind(), ErrorKind::QuotaExceeded);

    // Disconnecting one makes room.
    ftp.pool.disconnect(ftp.pool.attached_site("device:1").expect("held"));
    attach(&ftp, "device:extra");
}

#[test]
fn disconnect_closes_the_site_and_it_is_gone() {
    let client = Client::new();
    let (outcome, counts) = attach(&client, "device:aa");
    let site = site_of(&outcome);

    client.pool.disconnect(site);

    eventually("the close", || counts.closes.load(Ordering::SeqCst) == 1);

    assert_eq!(
        client.pool.fs(site).map(|_| ()).expect_err("gone").kind(),
        ErrorKind::NotConnected
    );
    assert_eq!(client.pool.attached_site("device:aa"), None);

    // Disconnecting again closes nothing more; the key can be attached again, as a new site.
    client.pool.disconnect(site);

    let (again, _) = attach(&client, "device:aa");

    assert_ne!(site_of(&again), site);
    assert_eq!(counts.closes.load(Ordering::SeqCst), 1);
}

#[test]
fn shut_down_closes_the_site_once_and_attaching_after_it_is_refused() {
    let client = Client::new();
    let (_, counts) = attach(&client, "device:aa");

    client.pool.shut_down();
    client.pool.shut_down();

    assert_eq!(counts.closes.load(Ordering::SeqCst), 1);

    let error = client
        .pool
        .attach("device:bb", "a device", |_| unreachable!("the pool is down"))
        .map(|_| ())
        .expect_err("down");

    assert_eq!(error.kind(), ErrorKind::NotConnected);
}

#[test]
fn an_idle_site_is_told_how_long_the_pool_lets_one_be_idle() {
    let idle = Duration::from_millis(400);
    let client = Client::with(Timeouts { idle, ..quick() });
    let (_, counts) = attach(&client, "device:aa");

    eventually("the idle check", || counts.idles.load(Ordering::SeqCst) >= 2);

    assert_eq!(*counts.last_idle.lock().expect("idle"), Some(idle));
    assert_eq!(counts.closes.load(Ordering::SeqCst), 0);
}

#[test]
fn a_server_connect_does_not_reuse_an_attached_site() {
    let ftp = Ftp::new(FtpSettings::default());
    let (device, _) = attach(&ftp, "device:aa");
    let server = ftp.connect(RemoteProtocol::Ftps, Some(PASSWORD)).expect("a server");

    assert_ne!(site_of(&device), site_of(&server));
}
