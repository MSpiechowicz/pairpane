//! A server that answers a byte at a time: every read of the client returns in time, and the answer never ends. The limits of
//! the sockets are no help against it; what ends the wait is the clock (the handshake limit for a connect, the request limit
//! for an exchange, the listing limit for a listing), and a disconnect ends it at once.

use std::io::{self, ErrorKind};
use std::sync::atomic::AtomicBool;
use std::thread;
use std::time::{Duration, Instant};

use pairpane_core::model::{ConnectOutcome, RemoteProtocol, SiteId};
use pairpane_core::vfs::RemoteFs;
use pretty_assertions::assert_eq;

use super::{Client, PASSWORD, assert_clean, read_file};
use crate::Timeouts;
use crate::ftp::Limits;
use crate::test_server::ftp::{Payload, Script, ScriptServer};
use crate::tests::{path, quick};

const HANDSHAKE: Duration = Duration::from_millis(1500);
const REQUEST: Duration = Duration::from_millis(1000);

/// What a call may take over its limit on a busy machine.
const SLACK: Duration = Duration::from_millis(2500);

/// Limits short enough to wait for.
fn fast() -> Timeouts {
    Timeouts {
        connect: Duration::from_secs(1),
        handshake: HANDSHAKE,
        request: REQUEST,
        ..quick()
    }
}

/// `elapsed` is within `[limit - 300 ms, limit + SLACK)`: it was the limit that ended the wait, and it did.
fn assert_ended_by(elapsed: Duration, limit: Duration) {
    assert!(
        elapsed + Duration::from_millis(300) >= limit && elapsed < limit + SLACK,
        "ended after {elapsed:?}, the limit is {limit:?}"
    );
}

fn assert_timed_out(error: &std::io::Error) {
    assert_eq!(error.kind(), ErrorKind::TimedOut);
    assert_eq!(error.to_string(), "the server did not answer in time");
}

#[test]
fn a_greeting_that_trickles_ends_the_connect_within_the_handshake_limit() {
    let client = Client::with(fast());
    let server = Script::new().trickle_greeting().start();
    let started = Instant::now();
    let error = client
        .connect_to(RemoteProtocol::Ftp, server.port(), Some(PASSWORD))
        .expect_err("a timeout");

    assert_timed_out(&error);
    assert_ended_by(started.elapsed(), REQUEST);
    assert_clean(&error, server.port(), &[]);
}

#[test]
fn a_reply_that_trickles_while_signing_in_ends_the_connect_within_the_limits() {
    for verb in ["PASS", "TYPE", "FEAT", "PWD"] {
        let client = Client::with(fast());
        let server = Script::new().trickle_reply(verb).start();
        let started = Instant::now();
        let error = client
            .connect_to(RemoteProtocol::Ftp, server.port(), Some(PASSWORD))
            .expect_err("a timeout");

        assert_timed_out(&error);
        assert!(started.elapsed() < HANDSHAKE + SLACK, "{verb}: {:?}", started.elapsed());
        assert_clean(&error, server.port(), &[]);
    }
}

#[test]
fn connects_that_hang_do_not_keep_a_good_server_from_connecting() {
    let client = Client::with(fast());
    let (first, second) = (
        Script::new().trickle_greeting().start(),
        Script::new().trickle_greeting().start(),
    );
    let good = Script::new().start();

    let client = &client;

    thread::scope(|scope| {
        let hanging = [&first, &second].map(|server| {
            scope.spawn(move || {
                client
                    .connect_to(RemoteProtocol::Ftp, server.port(), Some(PASSWORD))
                    .expect_err("a timeout")
            })
        });

        // Both of the connects that are set up at once are on the trickling servers.
        let started = Instant::now();

        while first.connections() + second.connections() < 2 {
            assert!(started.elapsed() < Duration::from_secs(5), "the connects did not start");
            thread::sleep(Duration::from_millis(5));
        }

        let started = Instant::now();
        let outcome = client
            .connect_to(RemoteProtocol::Ftp, good.port(), Some(PASSWORD))
            .expect("the good server connects once the others gave up");

        assert!(matches!(outcome, ConnectOutcome::Connected { .. }), "{outcome:?}");
        assert!(started.elapsed() < HANDSHAKE + SLACK, "{:?}", started.elapsed());

        for join in hanging {
            assert_timed_out(&join.join().expect("a result"));
        }
    });
}

/// A site on a scripted server, and what it is made of.
fn connected(script: Script, timeouts: Timeouts) -> (Client, ScriptServer, SiteId) {
    let client = Client::with(timeouts);
    let server = script.start();
    let ConnectOutcome::Connected { site, .. } = client
        .connect_to(RemoteProtocol::Ftp, server.port(), Some(PASSWORD))
        .expect("connected")
    else {
        panic!("expected a connection");
    };

    (client, server, site)
}

#[test]
fn a_look_at_a_path_whose_answer_trickles_ends_within_the_request_limit() {
    let (client, server, site) = connected(Script::new().trickle_reply("MLST"), fast());
    let fs = client.pool.fs(site).expect("a site");
    let started = Instant::now();
    let error = fs.lstat(&path("/a.txt")).expect_err("a timeout");

    assert_timed_out(&error);
    assert_ended_by(started.elapsed(), REQUEST);
    assert_clean(&error, server.port(), &[]);
}

/// A script of a file of 100 bytes whose closing reply comes a byte at a time.
fn trickling_end() -> Script {
    Script::new().file(vec![b'q'; 100]).trickle_transfer_end()
}

#[test]
fn a_closing_reply_that_trickles_ends_the_read_within_the_request_limit() {
    let (client, _server, site) = connected(trickling_end(), fast());
    let fs = client.pool.fs(site).expect("a site");
    let started = Instant::now();

    // All 100 bytes of the file came and its data connection ended: the file is whole, whatever the reply is.
    let content = read_file(&*fs, "/f.bin").expect("a whole file");

    assert_eq!(content, vec![b'q'; 100]);
    assert_ended_by(started.elapsed(), REQUEST);
}

#[test]
fn a_closing_reply_that_trickles_fails_a_file_that_is_not_the_size_it_was_said_to_be() {
    let (client, _server, site) = connected(trickling_end().size(500), fast());
    let fs = client.pool.fs(site).expect("a site");
    let started = Instant::now();
    let error = read_file(&*fs, "/f.bin").expect_err("a timeout");

    assert_timed_out(&error);
    assert_ended_by(started.elapsed(), REQUEST);
}

/// Runs `call` on the files of a site on `script`, and disconnects the site while it waits on the server (the limits are
/// long: it is the disconnect that ends the call). The call ends with `NotConnected`, within a moment.
fn disconnect_ends(script: Script, call: impl FnOnce(&dyn RemoteFs) -> io::Error + Send) {
    let (client, server, site) = connected(script, quick());
    let fs = client.pool.fs(site).expect("a site");
    let mut after = Duration::MAX;

    thread::scope(|scope| {
        let waiting = scope.spawn(|| call(&*fs));

        // The call is waiting on the server by now.
        thread::sleep(Duration::from_millis(500));

        let disconnected = Instant::now();

        client.pool.disconnect(site);

        let error = waiting.join().expect("the call ended");

        after = disconnected.elapsed();

        assert_eq!(error.kind(), ErrorKind::NotConnected);
        assert_clean(&error, server.port(), &[]);
    });

    assert!(after < Duration::from_secs(2), "{after:?}");
}

#[test]
fn a_disconnect_ends_a_call_that_waits_for_a_reply() {
    disconnect_ends(Script::new().trickle_reply("MLST"), |fs| {
        fs.lstat(&path("/a.txt")).expect_err("closed")
    });
}

#[test]
fn a_disconnect_ends_a_read_that_waits_for_data() {
    let script = Script::new().file(vec![b'q'; 4096]).stall_data_after(10);

    disconnect_ends(script, |fs| read_file(fs, "/f.bin").expect_err("closed"));
}

#[test]
fn a_listing_that_goes_on_too_long_is_ended_by_its_own_limit() {
    let client = Client::new();

    client.pool.limit_ftp_listing(Limits {
        listing_time: Duration::from_millis(400),
        ..Limits::STANDARD
    });

    // The server stops sending after the first line; the limit of a read is ten seconds.
    let server = Script::new()
        .features(&[])
        .listing(Payload::Repeat {
            line: b"-rw-r--r-- 1 u g 5 Jan 01 2024 f\r\n".to_vec(),
            times: 1_000_000,
        })
        .stall_data_after(1000)
        .start();
    let fs = client.fs_on(RemoteProtocol::Ftp, server.port());
    let started = Instant::now();
    let error = fs.read_dir(&path("/"), &AtomicBool::new(false)).expect_err("a timeout");

    assert_timed_out(&error);
    assert!(started.elapsed() < Duration::from_secs(4), "{:?}", started.elapsed());
}
