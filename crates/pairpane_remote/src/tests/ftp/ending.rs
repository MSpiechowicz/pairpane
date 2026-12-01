//! How a transfer ends, and how it is ended from outside: a stop while the server is silent, a server that answers only
//! after the client closed the data connection, a site that is closed while it opens a connection, and a file whose last
//! reply is lost.

use std::io::ErrorKind;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use pairpane_core::model::{ConnectOutcome, RemoteProtocol};
use pretty_assertions::assert_eq;

use super::hostile::site;
use super::{Client, Ftp, PASSWORD, assert_clean, names, read_file};
use crate::test_server::ftp::{Payload, Script, ScriptServer};
use crate::tests::down_rig::wait_until;
use crate::tests::path;
use crate::tests::transfer_fs::pattern;

/// Sets `cancel` after a moment, while `call` waits on the server; how long `call` took, and what it gave.
fn cancelled_during<T: Send>(cancel: &AtomicBool, call: impl FnOnce() -> T + Send) -> (Duration, T) {
    thread::scope(|scope| {
        let waiting = scope.spawn(|| {
            let started = Instant::now();
            let result = call();

            (started.elapsed(), result)
        });

        thread::sleep(Duration::from_millis(300));
        cancel.store(true, Ordering::Relaxed);

        waiting.join().expect("the call ended")
    })
}

/// The call that was waiting ended with the stop, within a moment of it.
fn assert_stopped(took: Duration, error: &std::io::Error, server: &ScriptServer) {
    assert_eq!(error.kind(), ErrorKind::Interrupted);
    assert!(took < Duration::from_secs(1), "{took:?}");
    assert_clean(error, server.port(), &[]);
}

#[test]
fn a_stop_ends_a_read_that_waits_for_a_silent_server_within_a_moment() {
    let (_client, server, fs) = site(Script::new().file(vec![b'q'; 4096]).stall_data_after(10));
    let mut reader = fs.open_read(&path("/f.bin")).expect("a file");
    let cancel = AtomicBool::new(false);
    let mut buffer = [0_u8; 4096];
    let mut got = 0;

    while got < 10 {
        got += reader.read(&mut buffer, &cancel).expect("the first bytes");
    }

    // The server sends nothing more, and the limit of a read is ten seconds.
    let (took, result) = cancelled_during(&cancel, || reader.read(&mut buffer, &cancel));

    assert_stopped(took, &result.expect_err("a stop"), &server);
}

#[test]
fn a_stop_ends_a_listing_that_waits_for_a_silent_server_within_a_moment() {
    let script = Script::new()
        .features(&[])
        .listing(Payload::Repeat {
            line: b"-rw-r--r-- 1 u g 5 Jan 01 2024 f\r\n".to_vec(),
            times: 1_000_000,
        })
        .stall_data_after(1000);
    let (_client, server, fs) = site(script);
    let cancel = AtomicBool::new(false);
    let (took, result) = cancelled_during(&cancel, || fs.read_dir(&path("/"), &cancel));

    assert_stopped(took, &result.expect_err("a stop"), &server);
}

/// The most that a call may take when the server's answer waits for the client to close the data connection: it is the
/// client's closing that lets it go, not the wait that the server gives up after.
const PROMPT: Duration = Duration::from_secs(2);

#[test]
fn a_file_is_read_from_a_server_that_answers_only_after_the_data_connection_was_closed() {
    let bytes = pattern(50_000);
    let (_client, _server, fs) = site(Script::new().file(bytes.clone()).end_after_client_closes());
    let started = Instant::now();

    assert!(read_file(&*fs, "/f.bin").expect("a whole file") == bytes);
    assert!(started.elapsed() < PROMPT, "{:?}", started.elapsed());

    // The connection came back whole: the next read is on it.
    let started = Instant::now();

    assert!(read_file(&*fs, "/f.bin").expect("a whole file") == bytes);
    assert!(started.elapsed() < PROMPT, "{:?}", started.elapsed());
}

#[test]
fn a_listing_is_read_from_a_server_that_answers_only_after_the_data_connection_was_closed() {
    let script = Script::new()
        .features(&[])
        .listing("-rw-r--r-- 1 u g 5 Jan 01 2024 f\r\n")
        .end_after_client_closes();
    let (_client, _server, fs) = site(script);
    let started = Instant::now();

    assert_eq!(names(&*fs, "/"), ["f"]);
    assert!(started.elapsed() < PROMPT, "{:?}", started.elapsed());
}

#[test]
fn closing_the_site_ends_a_call_that_waits_for_a_connection_that_is_being_opened() {
    let client = Client::new();
    let server = Script::new().file(vec![b'q'; 100]).trickle_greeting_after(1).start();
    let ConnectOutcome::Connected { site, .. } = client
        .connect_to(RemoteProtocol::Ftp, server.port(), Some(PASSWORD))
        .expect("connected")
    else {
        panic!("expected a connection");
    };
    let fs = client.pool.fs(site).expect("a site");

    // The only connection is in use by a file that was opened: the next call opens another, and the server never finishes
    // its greeting (the limits of a connect are ten seconds).
    let held = fs.open_read(&path("/f.bin")).expect("a file");
    let mut after = Duration::MAX;

    thread::scope(|scope| {
        let waiting = scope.spawn(|| fs.read_dir(&path("/"), &AtomicBool::new(false)));

        // The second connection is made, and waits for the end of the greeting.
        wait_until("the second connection", || server.connections() == 2);
        thread::sleep(Duration::from_millis(200));

        let started = Instant::now();

        client.pool.disconnect(site);

        let error = waiting.join().expect("the call ended").expect_err("closed");

        after = started.elapsed();

        assert_eq!(error.kind(), ErrorKind::NotConnected);
        assert_clean(&error, server.port(), &[]);
    });

    drop(held);

    assert!(after < Duration::from_secs(2), "{after:?}");
}

#[test]
fn a_file_whose_data_closed_in_order_is_whole_when_the_last_reply_is_lost_on_ftps() {
    let ftp = Ftp::offered();
    let proxy = ftp.server.proxy();
    // More than the sockets between the two hold: the server cannot be done before the client reads.
    let bytes = pattern(24_000_000);

    ftp.server.put("big.bin", &bytes);

    let fs = ftp.fs_on(RemoteProtocol::Ftps, proxy.port());
    let mut reader = fs.open_read(&path("/big.bin")).expect("a file");

    // Its last reply never reaches the client: the connection it comes on is lost.
    proxy.hold_replies(true);
    proxy.drop_connections();

    let cancel = AtomicBool::new(false);
    let mut buffer = vec![0_u8; 1 << 20];
    let mut got = Vec::with_capacity(bytes.len());

    loop {
        match reader.read(&mut buffer, &cancel).expect("the data") {
            0 => break,
            count => got.extend_from_slice(&buffer[..count]),
        }
    }

    assert!(got == bytes, "the whole file, closed by the server in order");
}
