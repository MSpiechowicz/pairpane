//! A folder of a plain FTP server in this process, listed into a pane through `remote_open`'s own path.

use pairpane_core::model::{EntryKind, PaneCapabilities, RemoteProtocol};
use pairpane_remote::test_server::ftp::{CertKind, Tls};
use tauri::async_runtime::block_on;

use super::*;
use crate::commands::archives::fixtures::collecting;
use crate::commands::remote::ftp_tests::FtpFixture;

#[test]
fn the_home_folder_of_an_ftp_server_is_listed_into_the_pane_read_only() {
    let fixture = FtpFixture::new(RemoteProtocol::Ftp, Tls::Off, CertKind::Trusted);
    let site = fixture.site();
    let pool = fixture.remotes.pool().expect("a pool");
    fixture.server.put("notes.txt", b"twelve bytes");
    fixture.server.put("sub/inner.txt", b"x");

    let (channel, events) = collecting();
    let home = RemotePath::new("/").expect("a path");
    let handle = start(
        &Panes::default(),
        PaneId::Left,
        site,
        home,
        true,
        channel,
        Box::new(move || pool.fs(site)),
    )
    .expect("started");

    block_on(handle).expect("the thread ended");

    let events = events.lock().expect("not poisoned").clone();
    let Some(ListEvent::Start {
        path,
        capabilities,
        total,
        ..
    }) = events.first()
    else {
        panic!("a start comes first: {events:?}");
    };
    let mut entries = Vec::new();

    for event in &events {
        if let ListEvent::Batch { entries: batch, .. } = event {
            entries.extend(batch.iter().map(|entry| (entry.name.clone(), entry.kind, entry.size)));
        }
    }

    assert_eq!((path.as_str(), *total), ("/", 2));
    assert_eq!(*capabilities, PaneCapabilities::READ_ONLY);
    assert_eq!(
        entries,
        [
            ("sub".to_owned(), EntryKind::Dir, 0),
            ("notes.txt".to_owned(), EntryKind::File, 12)
        ]
    );
    assert!(matches!(events.last(), Some(ListEvent::Done { .. })), "{events:?}");
}
