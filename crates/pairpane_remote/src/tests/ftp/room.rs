//! A server with room for fewer connections than the site would open: the site keeps to what the server takes, and tries for
//! more again later.

use std::io::ErrorKind;
use std::time::Duration;

use pairpane_core::model::RemoteProtocol;
use pretty_assertions::assert_eq;

use super::Client;
use crate::Timeouts;
use crate::ftp::Limits;
use crate::test_server::ftp::Script;
use crate::tests::{path, quick};

#[test]
fn a_limit_that_a_421_lowered_is_raised_again_after_a_while() {
    let client = Client::with(Timeouts {
        request: Duration::from_secs(1),
        ..quick()
    });

    client.pool.limit_ftp_listing(Limits {
        recover: Duration::from_millis(300),
        ..Limits::STANDARD
    });

    // Two connections at a time are let in; a file that is opened holds its connection until it is read.
    let server = Script::new().file(vec![b'x'; 100]).max_connections(2).start();
    let fs = client.fs_on(RemoteProtocol::Ftp, server.port());
    let (first, second) = (
        fs.open_read(&path("/f.bin")).expect("a file"),
        fs.open_read(&path("/f.bin")).expect("a second file"),
    );

    // The third connection is turned away: the site takes it that two is all there is, and waits for one to be free.
    let error = fs.open_read(&path("/f.bin")).map(|_| ()).expect_err("no room");

    assert_eq!(error.kind(), ErrorKind::TimedOut);
    assert_eq!(error.to_string(), "the server is busy");

    // The server has room now; the site does not know. After the time the limit gave up, it tries one more.
    server.allow_connections(5);

    let third = fs.open_read(&path("/f.bin")).expect("a third file");

    drop((first, second, third));
}

#[test]
fn a_limit_that_a_421_lowered_is_forgotten_when_no_connection_is_left() {
    let client = Client::with(Timeouts {
        request: Duration::from_secs(1),
        ..quick()
    });
    let server = Script::new().file(vec![b'x'; 100]).max_connections(1).start();
    let fs = client.fs_on(RemoteProtocol::Ftp, server.port());
    let held = fs.open_read(&path("/f.bin")).expect("a file");

    fs.open_read(&path("/f.bin")).map(|_| ()).expect_err("no room");

    // An open file that is dropped unfinished closes its connection: the site has none, and no memory of the limit.
    drop(held);
    server.allow_connections(3);

    let (first, second) = (
        fs.open_read(&path("/f.bin")).expect("a file"),
        fs.open_read(&path("/f.bin")).expect("a second file"),
    );

    drop((first, second));
}
