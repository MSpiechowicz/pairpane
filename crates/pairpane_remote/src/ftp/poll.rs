//! Reads of a data connection that wait for data without blocking.
//!
//! The data socket of a transfer is not blocking: a read that finds nothing says so at once, and the caller waits a moment
//! and asks again. That is what lets a stop (the user cancels a copy, or a pane's listing) be noticed in a moment however
//! quiet the server is: a blocking read cannot look at anything else until it returns, and the limit of a socket's read is
//! the request limit, tens of seconds. The other way to look at a flag while a read blocks is a thread that watches it,
//! which a flag that is only borrowed for the call cannot be given to, and one per read would cost more than the reads of a
//! fast download.
//!
//! The pauses between two asks start short and grow to [`LONGEST_PAUSE`] while nothing comes, so that a download that is
//! faster than the network does not wait for long and a stalled one does not spin. A socket that never blocks has no limit
//! of its own either: the limit of the wait is the one given here (and the clock of a watch, see
//! [`watch`](super::watch), which shuts the connection down).

use std::io::{self, Read};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use crate::error::{cancelled, timed_out};

/// How long the first wait for data is.
const FIRST_PAUSE: Duration = Duration::from_micros(250);

/// How long a wait for data may be after nothing came for a while: the time a stop takes to be noticed, at the most.
const LONGEST_PAUSE: Duration = Duration::from_millis(20);

/// Reads from `source`, whose socket does not block, once there is something to read.
///
/// `cancel` is looked at before every ask. A read that has found nothing for `limit` fails.
///
/// # Errors
///
/// `Interrupted` once `cancel` is set (and only then: an interrupted read of the source is repeated), `TimedOut` when
/// nothing came within `limit`, and what the source says otherwise.
pub(super) fn read(source: &mut impl Read, buf: &mut [u8], cancel: &AtomicBool, limit: Duration) -> io::Result<usize> {
    let started = Instant::now();
    let mut pause = FIRST_PAUSE;

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(cancelled());
        }

        match source.read(buf) {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            other => return other,
        }

        if started.elapsed() >= limit {
            return Err(timed_out());
        }

        thread::sleep(pause);

        pause = (pause * 2).min(LONGEST_PAUSE);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::*;

    /// A source that says what it is told, one answer per read.
    struct Script(VecDeque<io::Result<usize>>);

    impl Read for Script {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            self.0.pop_front().unwrap_or(Ok(0))
        }
    }

    fn would_block() -> io::Result<usize> {
        Err(io::ErrorKind::WouldBlock.into())
    }

    #[test]
    fn a_read_waits_for_data_and_gives_it() {
        let mut source = Script(VecDeque::from([would_block(), would_block(), Ok(7)]));
        let count = read(
            &mut source,
            &mut [0; 8],
            &AtomicBool::new(false),
            Duration::from_secs(5),
        );

        assert_eq!(count.expect("data"), 7);
    }

    #[test]
    fn a_read_that_is_interrupted_is_repeated_and_is_not_a_stop() {
        let mut source = Script(VecDeque::from([Err(io::ErrorKind::Interrupted.into()), Ok(3)]));
        let count = read(
            &mut source,
            &mut [0; 8],
            &AtomicBool::new(false),
            Duration::from_secs(5),
        );

        assert_eq!(count.expect("data"), 3);
    }

    #[test]
    fn a_stop_ends_the_wait_within_a_moment_and_is_interrupted() {
        let mut source = Script(std::iter::repeat_with(would_block).take(10_000).collect());
        let cancel = AtomicBool::new(false);
        let started = Instant::now();

        let error = thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(Duration::from_millis(100));
                cancel.store(true, Ordering::Relaxed);
            });

            read(&mut source, &mut [0; 8], &cancel, Duration::from_secs(60)).expect_err("a stop")
        });

        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        assert!(started.elapsed() < Duration::from_secs(1), "{:?}", started.elapsed());
    }

    #[test]
    fn a_wait_that_lasts_past_the_limit_times_out() {
        let mut source = Script(std::iter::repeat_with(would_block).take(10_000).collect());
        let error = read(
            &mut source,
            &mut [0; 8],
            &AtomicBool::new(false),
            Duration::from_millis(60),
        )
        .expect_err("a timeout");

        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    }

    #[test]
    fn an_end_of_the_data_and_a_failure_are_given_as_they_are() {
        let mut source = Script(VecDeque::from([Ok(0)]));
        let none = AtomicBool::new(false);

        assert_eq!(
            read(&mut source, &mut [0; 8], &none, Duration::from_secs(5)).expect("the end"),
            0
        );

        let mut source = Script(VecDeque::from([Err(io::ErrorKind::UnexpectedEof.into())]));
        let error = read(&mut source, &mut [0; 8], &none, Duration::from_secs(5)).expect_err("a failure");

        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
    }
}
