//! A connection that is lost: the next read opens another one without a question, a server that is gone fails fast with
//! fixed words, and a file that is cut in the middle fails its item and leaves nothing.

use std::time::{Duration, Instant};

use pairpane_core::model::{OpKind, Outcome, RemoteProtocol};
use pretty_assertions::assert_eq;

use super::jobs::{Jobs, stalling_server, wait_in_the_file};
use super::{Client, Ftp, PASSWORD, assert_clean, list_error, names, read_file};
use crate::Timeouts;
use crate::tests::quick;

#[test]
fn a_dropped_connection_is_opened_again_by_the_next_read() {
    let ftp = Ftp::offered();
    let proxy = ftp.server.proxy();

    ftp.server.put("docs/a.txt", b"still here");

    let fs = ftp.fs_on(RemoteProtocol::Ftps, proxy.port());

    assert_eq!(names(&*fs, "/docs"), ["a.txt"]);
    assert_eq!(proxy.connections(), 1);

    for round in 2..=3 {
        proxy.drop_connections();

        assert_eq!(names(&*fs, "/docs"), ["a.txt"], "listing after drop {round}");
        assert_eq!(proxy.connections(), round);
    }

    proxy.drop_connections();

    assert_eq!(read_file(&*fs, "/docs/a.txt").expect("a file"), b"still here");
    assert_eq!(
        ftp.server.password_attempts(),
        ftp.server.connections(),
        "each connection signed in once"
    );
    assert!(
        ftp.server.passwords().iter().all(|password| password == PASSWORD),
        "no question was asked again"
    );
}

#[test]
fn a_connection_left_idle_is_closed_and_opened_again_without_a_question() {
    let ftp = Ftp::offered();
    let client = Client::with(Timeouts {
        idle: Duration::from_millis(200),
        ..quick()
    });

    client.pool.trust_test_root(&ftp.server.ca_der());
    ftp.server.put("a.txt", b"x");

    let fs = client.fs_on(RemoteProtocol::Ftps, ftp.server.port());

    assert_eq!(names(&*fs, "/"), ["a.txt"]);
    assert_eq!(ftp.server.connections(), 1);

    std::thread::sleep(Duration::from_millis(800));

    assert_eq!(names(&*fs, "/"), ["a.txt"]);
    assert_eq!(ftp.server.connections(), 2);
    assert_eq!(ftp.server.passwords(), [PASSWORD, PASSWORD]);
}

#[test]
fn a_server_that_is_gone_fails_with_fixed_words_and_fails_again_at_once() {
    let Ftp { server, client } = Ftp::offered();

    server.put("a.txt", b"x");

    let fs = client.fs_on(RemoteProtocol::Ftps, server.port());
    let (port, root) = (server.port(), server.root().display().to_string());

    assert_eq!(names(&*fs, "/"), ["a.txt"]);
    drop(server);

    let first = list_error(&*fs, "/");

    assert_clean(&first, port, &[&root]);

    let started = Instant::now();
    let second = list_error(&*fs, "/");

    assert_eq!((second.kind(), second.to_string()), (first.kind(), first.to_string()));
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "{:?}",
        started.elapsed()
    );

    let third = fs
        .open_read(&crate::tests::path("/a.txt"))
        .map(|_| ())
        .expect_err("a failure");

    assert_eq!(third.to_string(), first.to_string());
}

#[test]
fn a_file_cut_in_the_middle_fails_its_item_and_leaves_nothing() {
    let client = Client::new();
    let server = stalling_server();
    let port = server.port();
    let fs = client.fs_on(RemoteProtocol::Ftp, port);
    let jobs = Jobs::new();
    let job = jobs.start(jobs.download(OpKind::Copy, &fs, "/", &["big.bin"]));

    wait_in_the_file(&server, &jobs);
    drop(server);

    let ended = jobs.ended(job);

    assert_eq!(ended.outcome, Outcome::Done);
    assert_eq!(ended.failed(), ["big.bin"], "{ended:?}");
    assert_clean(&std::io::Error::other(ended.errors[0].error.message.clone()), port, &[]);
    assert_eq!(jobs.local_tree(), Vec::<String>::new(), "no partial file is left");
}
