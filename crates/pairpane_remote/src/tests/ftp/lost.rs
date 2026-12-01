//! A connection that is lost: the next read opens another one without a question, a server that is gone fails fast with
//! fixed words, and a file that is cut in the middle fails its item and leaves nothing.

use std::io::ErrorKind;
use std::time::{Duration, Instant};

use pairpane_core::model::{OpKind, Outcome, RemoteProtocol};
use pretty_assertions::assert_eq;

use super::jobs::{Jobs, stalling_server, wait_in_the_file};
use super::{Client, Ftp, PASSWORD, assert_clean, list_error, names, read_file};
use crate::Timeouts;
use crate::test_server::ftp::{Script, ScriptServer};
use crate::tests::down_rig::wait_until;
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

    let proxy = ftp.server.proxy();
    let fs = client.fs_on(RemoteProtocol::Ftps, proxy.port());

    assert_eq!(names(&*fs, "/"), ["a.txt"]);
    assert_eq!(proxy.connections(), 1);

    // Nothing is asked of the site meanwhile (that would start the idle time again): the connection is watched until it is
    // closed, as slowly as a busy machine does it.
    wait_until("the idle connection to be closed", || proxy.open_connections() == 0);

    assert_eq!(names(&*fs, "/"), ["a.txt"]);
    assert_eq!(proxy.connections(), 2);
    assert_eq!(ftp.server.connections(), 2);
    assert_eq!(ftp.server.passwords(), [PASSWORD, PASSWORD]);
}

/// A site on a scripted server of a file `f.bin` whose data is `bytes`.
fn serving(script: Script) -> (Client, ScriptServer, std::sync::Arc<dyn pairpane_core::vfs::RemoteFs>) {
    let client = Client::new();
    let server = script.start();
    let fs = client.fs_on(RemoteProtocol::Ftp, server.port());

    (client, server, fs)
}

#[test]
fn a_file_whose_data_all_came_is_whole_when_the_control_connection_is_lost_after_it() {
    let bytes: Vec<u8> = (0..=255).cycle().take(100_000).collect();
    let (_client, server, fs) = serving(Script::new().file(bytes.clone()).hang_up_after_data());

    assert!(read_file(&*fs, "/f.bin").expect("a whole file") == bytes);
    assert_eq!(server.connections(), 1);

    // The connection that lost its reply is not used again.
    assert!(read_file(&*fs, "/f.bin").expect("a whole file") == bytes);
    assert_eq!(server.connections(), 2);
}

#[test]
fn a_file_that_is_short_of_its_size_fails_when_the_control_connection_is_lost_after_it() {
    let (_client, server, fs) = serving(Script::new().file(vec![b'x'; 100]).size(200).hang_up_after_data());
    let error = read_file(&*fs, "/f.bin").expect_err("a failure");

    assert_eq!(error.kind(), ErrorKind::ConnectionAborted);
    assert_clean(&error, server.port(), &[]);
}

#[test]
fn a_reply_that_says_the_transfer_failed_fails_the_file_whatever_came() {
    for (end, kind, text) in [
        ("426 closed", ErrorKind::Other, "the server ended the transfer"),
        ("451 local error", ErrorKind::Other, "the server refused it"),
        ("550 not allowed", ErrorKind::Other, "the server refused it"),
    ] {
        let (_client, server, fs) = serving(Script::new().file(vec![b'x'; 100]).transfer_end(end));
        let error = read_file(&*fs, "/f.bin").expect_err("a failure");

        assert_eq!((error.kind(), error.to_string().as_str()), (kind, text), "{end}");
        assert_clean(&error, server.port(), &[]);
    }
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

    // A server gone in the middle of the only item either fails that item, or (when the engine's next look already finds
    // it unreachable) ends the job as failed: both are right, and neither leaves a partial file.
    let message = match &ended.outcome {
        Outcome::Done => {
            assert_eq!(ended.failed(), ["big.bin"], "{ended:?}");
            ended.errors[0].error.message.clone()
        }
        Outcome::Failed { error } => error.message.clone(),
        other => panic!("the job ended as {other:?}"),
    };
    assert_clean(&std::io::Error::other(message), port, &[]);
    assert_eq!(jobs.local_tree(), Vec::<String>::new(), "no partial file is left");
}
