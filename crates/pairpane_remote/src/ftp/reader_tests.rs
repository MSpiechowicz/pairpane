use std::io::Write;
use std::net::TcpStream;
use std::thread;
use std::time::Instant;

use super::*;
use crate::ftp::watch::start;
use crate::ftp::watch::tests::pair;

fn error(kind: io::ErrorKind) -> io::Error {
    io::Error::from(kind)
}

/// The secure and plain streams that ended either way.
const ENDS: [(bool, Ended); 4] = [
    (true, Ended::Closed),
    (true, Ended::Cut),
    (false, Ended::Closed),
    (false, Ended::Cut),
];

#[test]
fn a_secure_stream_cut_without_its_closing_message_is_not_whole_without_a_reply() {
    for kind in [io::ErrorKind::ConnectionAborted, io::ErrorKind::TimedOut] {
        assert!(
            !is_whole_without_reply(true, Ended::Cut, 100, 100, &error(kind)),
            "{kind:?}"
        );
    }
}

#[test]
fn a_secure_stream_that_was_closed_in_order_is_whole_without_a_reply_when_the_size_adds_up() {
    for kind in [io::ErrorKind::ConnectionAborted, io::ErrorKind::TimedOut] {
        assert!(
            is_whole_without_reply(true, Ended::Closed, 100, 100, &error(kind)),
            "{kind:?}"
        );
    }
}

#[test]
fn a_plain_stream_keeps_the_rule_however_it_ended() {
    for ended in [Ended::Closed, Ended::Cut] {
        assert!(
            is_whole_without_reply(false, ended, 100, 100, &error(io::ErrorKind::ConnectionAborted)),
            "{ended:?}"
        );
    }
}

#[test]
fn a_size_that_does_not_add_up_is_never_whole() {
    for (secure, ended) in [(true, Ended::Closed), (false, Ended::Closed), (false, Ended::Cut)] {
        for received in [99, 101] {
            let error = error(io::ErrorKind::ConnectionAborted);

            assert!(!is_whole_without_reply(secure, ended, received, 100, &error));
        }
    }
}

#[test]
fn a_reply_that_says_no_is_never_taken_for_a_missing_one() {
    for kind in [
        io::ErrorKind::Other,
        io::ErrorKind::NotFound,
        io::ErrorKind::PermissionDenied,
    ] {
        for (secure, ended) in [(true, Ended::Closed), (false, Ended::Closed), (false, Ended::Cut)] {
            assert!(
                !is_whole_without_reply(secure, ended, 100, 100, &error(kind)),
                "{kind:?}"
            );
        }
    }
}

#[test]
fn a_reply_that_says_yes_is_asked_again_only_for_a_secure_stream_that_was_cut() {
    for (secure, ended) in ENDS {
        let settled = settle(secure, ended, Ok(()), 100, 100).expect("whole");
        let cut = secure && ended == Ended::Cut;

        assert_eq!(
            settled,
            if cut { Settled::Recheck } else { Settled::Whole },
            "{secure} {ended:?}"
        );
    }
}

#[test]
fn a_reply_that_is_lost_is_settled_by_the_size_only_where_the_end_can_be_trusted() {
    for (secure, ended) in ENDS {
        let lost = error(io::ErrorKind::ConnectionAborted);
        let settled = settle(secure, ended, Err(lost), 100, 100);
        let trusted = !secure || ended == Ended::Closed;

        assert_eq!(settled.is_ok(), trusted, "{secure} {ended:?}");

        if trusted {
            assert_eq!(settled.expect("whole"), Settled::WholeWithoutReply);
        }
    }
}

#[test]
fn a_reply_that_says_no_fails_the_file_whatever_the_end() {
    for (secure, ended) in ENDS {
        let refused = settle(secure, ended, Err(error(io::ErrorKind::Other)), 100, 100);

        assert_eq!(
            refused.expect_err("failed").kind(),
            io::ErrorKind::Other,
            "{secure} {ended:?}"
        );
    }
}

#[test]
fn a_file_is_whole_when_the_server_says_the_size_that_was_read() {
    recheck(Ok(100), 100).expect("whole");
}

#[test]
fn a_file_whose_size_is_not_the_one_that_was_read_changed() {
    for now in [99, 101, 4_000_000] {
        let error = recheck(Ok(now), 100).expect_err("changed");

        assert_eq!(error.kind(), io::ErrorKind::Other, "{now}");
        assert_eq!(error.to_string(), "the file changed while it was being read");
    }
}

#[test]
fn a_file_whose_size_cannot_be_had_fails_with_what_went_wrong() {
    let error = recheck(Err(error(io::ErrorKind::TimedOut)), 100).expect_err("failed");

    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
}

/// A source like a TLS stream that is sent tickets without end: it reads on inside one call, and never has data to give,
/// until its socket is shut down.
struct Flood(TcpStream);

impl Read for Flood {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        let mut scratch = [0_u8; 256];

        loop {
            match self.0.read(&mut scratch)? {
                0 => return Err(io::ErrorKind::UnexpectedEof.into()),
                _ => continue,
            }
        }
    }
}

#[test]
fn a_read_that_never_returns_to_the_caller_is_cut_by_its_watch() {
    let (client, mut server, cut) = pair();
    let started = Instant::now();
    let watch = start(&cut, started + Duration::from_millis(200));
    let mut source = Flood(client);

    let (read, fired) = thread::scope(|scope| {
        scope.spawn(move || while server.write_all(&[7; 256]).is_ok() {});

        read_watched(
            &mut source,
            &mut [0; 16],
            &AtomicBool::new(false),
            Duration::from_secs(60),
            watch,
        )
    });

    assert!(fired);
    // The read ends with an error, whichever the system gives for a socket cut under it: the end of the stream, a reset when
    // the sender still had bytes on the way, or (on Windows, where the waiting read is cancelled) an aborted operation. The
    // reader does not look at which: a read the watch cut is not used.
    let error = read.expect_err("cut");
    assert_ne!(error.kind(), io::ErrorKind::WouldBlock, "{error:?}");
    assert!(started.elapsed() < Duration::from_secs(3), "{:?}", started.elapsed());
}

/// Data that comes in pieces, each after a wait that is within the limit of a read.
struct Pieces;

impl Read for Pieces {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        thread::sleep(Duration::from_millis(100));

        buf[..10].fill(1);

        Ok(10)
    }
}

#[test]
fn a_download_whose_data_keeps_coming_is_not_cut_though_it_takes_longer_than_the_limit() {
    let (_client, _server, cut) = pair();
    let started = Instant::now();
    let limit = Duration::from_millis(300);

    for _ in 0..8 {
        let watch = start(&cut, Instant::now() + limit);
        let (read, fired) = read_watched(&mut Pieces, &mut [0; 16], &AtomicBool::new(false), limit, watch);

        assert_eq!(read.expect("data"), 10);
        assert!(!fired);
    }

    assert!(
        started.elapsed() > limit,
        "the whole took longer than the limit of a read"
    );
}
