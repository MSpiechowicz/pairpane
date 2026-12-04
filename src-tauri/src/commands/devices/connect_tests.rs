//! Tests of opening a paired device as a site: two devices paired in this process (see `fixtures.rs`), the app listing the
//! folders of the other through the pool of its remote state, as a pane does.

use std::io;
use std::sync::atomic::AtomicBool;

use pairpane_core::model::{ConnectOutcome, IpcErrorCode};
use pairpane_core::vfs::{RemoteEntry, RemotePath};
use tauri::async_runtime::block_on;

use super::connect::{Purpose, connect, connect_failure, site_key};
use super::convert_tests::NODE_ID;
use super::fixtures::{PEER_NAME, Rig};
use super::{LinkService, listed, unpair};
use crate::commands::remote::fixtures::without_pool;
use crate::error::CommandError;

fn said(error: &CommandError) -> String {
    serde_json::to_value(error).expect("json")["message"]
        .as_str()
        .expect("a text")
        .to_owned()
}

fn names_at(rig: &Rig, site: pairpane_core::model::SiteId, at: &str) -> Vec<String> {
    let fs = rig.remotes.pool().expect("a pool").fs(site).expect("the site");
    let mut entries: Vec<RemoteEntry> = fs
        .read_dir(&RemotePath::new(at).expect("a path"), &AtomicBool::new(false))
        .expect("listed");
    entries.sort_by(|a, b| a.name.cmp(&b.name));

    entries.into_iter().map(|entry| entry.name).collect()
}

#[test]
fn a_paired_device_opens_as_a_site_named_for_it_and_opens_once() {
    let rig = Rig::new();

    let first = rig.connect().expect("connected");
    let second = rig.connect().expect("connected");

    let ConnectOutcome::Connected { site, label, home } = &first else {
        panic!("expected a connection, got {first:?}");
    };
    assert_eq!((label.as_str(), home.as_str()), (PEER_NAME, "/"));
    assert_eq!(second, first);
    assert_eq!(
        rig.remotes
            .pool()
            .expect("a pool")
            .attached_site(&site_key(&rig.peer_id())),
        Some(*site)
    );
}

#[test]
fn the_folders_of_a_device_are_what_it_shares_and_a_new_pairing_shares_the_inbox_only() {
    let rig = Rig::new();
    let site = rig.site();

    assert_eq!(names_at(&rig, site, "/"), ["Inbox"]);

    rig.peer_shares_photos();

    assert_eq!(names_at(&rig, site, "/"), ["Inbox", "Photos"]);
    assert_eq!(names_at(&rig, site, "/Photos"), ["a.txt"]);
}

#[test]
fn a_device_that_does_not_let_this_one_in_is_refused_with_its_name_and_is_not_left_open() {
    let rig = Rig::new();
    rig.peer.unpair(&rig.app_id()).expect("unpaired");

    let error = rig.connect().expect_err("refused");

    assert_eq!(said(&error), format!("{PEER_NAME} does not let this computer in"));
    assert_eq!(
        rig.remotes
            .pool()
            .expect("a pool")
            .attached_site(&site_key(&rig.peer_id())),
        None
    );
}

#[test]
fn a_device_that_is_not_paired_or_a_pool_that_is_not_there_is_a_fixed_refusal() {
    let rig = Rig::new();
    let stranger = NODE_ID.parse().expect("a node id");

    let unknown = block_on(connect(rig.app.clone(), &rig.remotes, stranger)).expect_err("refused");
    assert_eq!(unknown.code(), IpcErrorCode::NotFound);

    let without = block_on(connect(rig.app.clone(), &without_pool(), rig.peer_id())).expect_err("refused");
    assert_eq!(without.code(), IpcErrorCode::Unsupported);
}

#[test]
fn unpairing_closes_the_site_of_the_device() {
    let rig = Rig::new();
    let site = rig.site();

    let left = block_on(unpair(&rig.service, &rig.remotes, &rig.peer_id().to_string())).expect("unpaired");

    assert!(left.is_empty());
    let pool = rig.remotes.pool().expect("a pool");
    assert_eq!(pool.attached_site(&site_key(&rig.peer_id())), None);
    assert!(pool.fs(site).is_err());
}

#[test]
fn unpairing_a_device_that_was_never_opened_leaves_the_other_sites_alone() {
    let rig = Rig::new();

    let left = block_on(unpair(&rig.service, &rig.remotes, &rig.peer_id().to_string())).expect("unpaired");

    assert!(left.is_empty());
}

#[test]
fn the_list_of_devices_is_empty_until_the_link_runs_and_never_starts_it() {
    let folder = tempfile::tempdir().expect("folder");
    let service = LinkService::new(
        Some(folder.path().to_owned()),
        "Desk".to_owned(),
        None,
        std::sync::Arc::new(|| {}),
    );

    assert!(listed(&service).expect("a list").is_empty());
    assert!(service.running().is_none());

    let rig = Rig::new();
    let devices = listed(&rig.service).expect("a list");
    assert_eq!(devices.len(), 1);
    assert_eq!(
        (devices[0].name.as_str(), devices[0].node_id.clone()),
        (PEER_NAME, rig.peer_id().to_string())
    );
}

#[test]
fn the_inbox_of_the_service_is_the_folder_a_paired_device_reaches_first() {
    let area = tempfile::tempdir().expect("folder");
    let inbox = area.path().join("Pairpane");
    std::fs::create_dir_all(&inbox).expect("folder");
    std::fs::write(inbox.join("sent.txt"), b"sent").expect("file");
    let folder = tempfile::tempdir().expect("folder");
    let service = LinkService::with_setup(
        Some(folder.path().to_owned()),
        "Desk".to_owned(),
        super::fixtures::loopback,
    )
    .with_inbox(inbox);
    let own = block_on(service.ensure_started()).expect("started");
    let other_dir = tempfile::tempdir().expect("folder");
    let (config, stores) = super::fixtures::loopback(other_dir.path(), "Phone");
    let other = block_on(pairpane_link::Link::start(config, stores)).expect("started");
    let offer = block_on(async { own.begin_pairing().expect("a code") });
    block_on(other.join(&offer.code, &own.this_device().expect("a device").target())).expect("paired");

    let site = other
        .device_site(
            own.this_device().expect("a device").node_id,
            pairpane_core::model::SiteId(3),
            "Desk".to_owned(),
        )
        .expect("a site");
    let listed = site
        .fs()
        .read_dir(&RemotePath::new("/Inbox").expect("a path"), &AtomicBool::new(false))
        .expect("listed");

    assert_eq!(
        listed.into_iter().map(|entry| entry.name).collect::<Vec<_>>(),
        ["sent.txt"]
    );
}

#[test]
fn what_cannot_be_opened_is_told_by_its_kind_in_fixed_words_with_the_name_of_the_device() {
    let table = [
        (
            io::ErrorKind::NotConnected,
            IpcErrorCode::Io,
            "Laptop could not be reached",
        ),
        (
            io::ErrorKind::ConnectionAborted,
            IpcErrorCode::Io,
            "Laptop could not be reached",
        ),
        (
            io::ErrorKind::Unsupported,
            IpcErrorCode::Unsupported,
            "Update Pairpane on Laptop to browse its files",
        ),
        (
            io::ErrorKind::PermissionDenied,
            IpcErrorCode::Forbidden,
            "Laptop does not let this computer in",
        ),
        (
            io::ErrorKind::TimedOut,
            IpcErrorCode::Timeout,
            "Laptop did not answer in time",
        ),
        (
            io::ErrorKind::QuotaExceeded,
            IpcErrorCode::Busy,
            "Too many sites are open. Disconnect one to open another.",
        ),
        (
            io::ErrorKind::ResourceBusy,
            IpcErrorCode::Busy,
            "Laptop is busy with other connections from this computer. Try again in a moment.",
        ),
        (
            io::ErrorKind::InvalidData,
            IpcErrorCode::Io,
            "The files of Laptop could not be opened",
        ),
    ];

    for (kind, code, text) in table {
        let error = connect_failure(kind, "Laptop", Purpose::Browse);

        assert_eq!((error.code(), said(&error).as_str()), (code, text), "{kind:?}");
    }
}

#[test]
fn a_device_that_is_too_old_is_told_what_was_wanted_of_it_and_every_other_failure_is_told_the_same() {
    let old = connect_failure(io::ErrorKind::Unsupported, "Laptop", Purpose::Send);
    assert_eq!(
        (old.code(), said(&old).as_str()),
        (IpcErrorCode::Unsupported, "Update Pairpane on Laptop to send it files.")
    );

    for kind in [
        io::ErrorKind::NotConnected,
        io::ErrorKind::PermissionDenied,
        io::ErrorKind::TimedOut,
        io::ErrorKind::QuotaExceeded,
        io::ErrorKind::ResourceBusy,
        io::ErrorKind::InvalidData,
    ] {
        let sending = connect_failure(kind, "Laptop", Purpose::Send);
        let browsing = connect_failure(kind, "Laptop", Purpose::Browse);

        assert_eq!(
            (sending.code(), said(&sending)),
            (browsing.code(), said(&browsing)),
            "{kind:?}"
        );
    }
}
