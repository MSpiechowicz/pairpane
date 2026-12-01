//! Reads and writes of a data connection that wait without blocking.
//!
//! The data socket of a transfer is not blocking: a read or a write that cannot go on says so at once, and the caller waits a
//! moment and asks again. That is what lets a stop (the user cancels a copy, or a pane's listing) be noticed in a moment
//! however quiet the server is: a blocking call cannot look at anything else until it returns, and the limit of a socket's
//! read is the request limit, tens of seconds. The other way to look at a flag while a call blocks is a thread that watches
//! it, which a flag that is only borrowed for the call cannot be given to, and one per call would cost more than the calls of
//! a fast transfer.
//!
//! The pauses between two asks start short and grow to [`LONGEST_PAUSE`] while nothing happens, so that a transfer that is
//! faster than the network does not wait for long and a stalled one does not spin. A socket that never blocks has no limit
//! of its own either: the limit of the wait is the one given here, and it counts the time without progress (a write that
//! took some bytes starts the count again); the clock of a watch (see [`watch`](super::watch)) shuts the connection down
//! besides. All of it is [`run`], which [`read`], [`write_all`] and [`flush`] share.

use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use crate::error::{cancelled, lost, timed_out};

/// How long the first wait is.
const FIRST_PAUSE: Duration = Duration::from_micros(250);

/// How long a wait may be after nothing happened for a while: the time a stop takes to be noticed, at the most.
const LONGEST_PAUSE: Duration = Duration::from_millis(20);

/// Repeats `op` for as long as it says that it would block.
///
/// `cancel` is looked at before every attempt. An attempt that is interrupted is repeated at once. Nothing happening for
/// `limit` fails; the count starts at the call, so a caller that makes progress calls again.
///
/// # Errors
///
/// `Interrupted` once `cancel` is set (and only then: an interrupted attempt is repeated), `TimedOut` when `op` would block
/// for `limit`, and what `op` says otherwise.
pub(super) fn run<T>(cancel: &AtomicBool, limit: Duration, mut op: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let started = Instant::now();
    let mut pause = FIRST_PAUSE;

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(cancelled());
        }

        match op() {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {
                // A source that is interrupted every time it is asked has no way out but the limit.
                if started.elapsed() >= limit {
                    return Err(timed_out());
                }

                continue;
            }
            other => return other,
        }

        if started.elapsed() >= limit {
            return Err(timed_out());
        }

        thread::sleep(pause);

        pause = (pause * 2).min(LONGEST_PAUSE);
    }
}

/// Reads from `source`, whose socket does not block, once there is something to read.
///
/// # Errors
///
/// As [`run`]: `Interrupted` once `cancel` is set, `TimedOut` when nothing came within `limit`, and what the source says
/// otherwise.
pub(super) fn read(source: &mut impl Read, buf: &mut [u8], cancel: &AtomicBool, limit: Duration) -> io::Result<usize> {
    run(cancel, limit, || source.read(buf))
}

/// Writes all of `buf` to `sink`, whose socket does not block, as it takes it. `limit` is the time the sink may take no
/// byte for.
///
/// # Errors
///
/// As [`run`], and a lost connection (`ConnectionAborted`) for a sink that takes no byte and does not say it would block.
pub(super) fn write_all(sink: &mut impl Write, mut buf: &[u8], cancel: &AtomicBool, limit: Duration) -> io::Result<()> {
    while !buf.is_empty() {
        match run(cancel, limit, || sink.write(buf))? {
            0 => return Err(lost()),
            taken => buf = &buf[taken..],
        }
    }

    Ok(())
}

/// Has `sink` send what it holds back, within `limit` of no progress.
///
/// # Errors
///
/// As [`run`].
pub(super) fn flush(sink: &mut impl Write, cancel: &AtomicBool, limit: Duration) -> io::Result<()> {
    run(cancel, limit, || sink.flush())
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

    /// Sets the stop 100 ms after `wait` (which is given the flag, and a minute) starts; it must end within a moment, with
    /// `Interrupted`.
    fn assert_stopped_within_a_moment(wait: impl FnOnce(&AtomicBool) -> io::Error) {
        let cancel = AtomicBool::new(false);
        let started = Instant::now();

        let error = thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(Duration::from_millis(100));
                cancel.store(true, Ordering::Relaxed);
            });

            wait(&cancel)
        });

        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        assert!(started.elapsed() < Duration::from_secs(1), "{:?}", started.elapsed());
    }

    #[test]
    fn a_source_that_is_always_interrupted_times_out_at_the_limit() {
        let started = Instant::now();
        let error = run(&AtomicBool::new(false), Duration::from_millis(60), || {
            Err::<(), _>(io::ErrorKind::Interrupted.into())
        })
        .expect_err("a timeout");

        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
    }

    #[test]
    fn a_stop_ends_the_wait_within_a_moment_and_is_interrupted() {
        let mut source = Script(std::iter::repeat_with(would_block).take(10_000).collect());

        assert_stopped_within_a_moment(|cancel| {
            read(&mut source, &mut [0; 8], cancel, Duration::from_secs(60)).expect_err("a stop")
        });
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

    /// A sink that says what it is told, one answer per write: how many bytes it takes, or an error.
    struct Taking {
        answers: VecDeque<io::Result<usize>>,
        got: Vec<u8>,
    }

    impl Taking {
        fn new(answers: impl IntoIterator<Item = io::Result<usize>>) -> Self {
            Self {
                answers: answers.into_iter().collect(),
                got: Vec::new(),
            }
        }
    }

    impl Write for Taking {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let taken = self.answers.pop_front().unwrap_or(Ok(buf.len()))?.min(buf.len());

            self.got.extend_from_slice(&buf[..taken]);

            Ok(taken)
        }

        fn flush(&mut self) -> io::Result<()> {
            match self.answers.pop_front() {
                Some(Err(error)) => Err(error),
                _ => Ok(()),
            }
        }
    }

    #[test]
    fn a_write_that_is_taken_in_parts_after_waits_is_all_given() {
        let mut sink = Taking::new([
            would_block(),
            Ok(3),
            would_block(),
            would_block(),
            Ok(2),
            Err(io::ErrorKind::Interrupted.into()),
        ]);

        write_all(&mut sink, b"abcdefgh", &AtomicBool::new(false), Duration::from_secs(5)).expect("written");

        assert_eq!(sink.got, b"abcdefgh");
    }

    #[test]
    fn the_limit_of_a_write_counts_the_time_without_progress_not_the_time_of_the_call() {
        /// Takes a byte only when it has been 40 ms since the last one.
        struct Slow(Instant, Vec<u8>);

        impl Write for Slow {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                if self.0.elapsed() < Duration::from_millis(40) {
                    return would_block();
                }

                self.0 = Instant::now();
                self.1.push(buf[0]);

                Ok(1)
            }

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let mut sink = Slow(Instant::now(), Vec::new());
        let started = Instant::now();

        write_all(&mut sink, b"12345", &AtomicBool::new(false), Duration::from_millis(150)).expect("written");

        assert_eq!(sink.1, b"12345");
        assert!(
            started.elapsed() > Duration::from_millis(150),
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn a_write_that_takes_nothing_for_the_limit_times_out() {
        let mut sink = Taking::new(std::iter::repeat_with(would_block).take(10_000));
        let error =
            write_all(&mut sink, b"abc", &AtomicBool::new(false), Duration::from_millis(60)).expect_err("a timeout");

        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    }

    #[test]
    fn a_stop_ends_a_write_before_any_attempt_and_is_interrupted() {
        let mut sink = Taking::new([Ok(1)]);
        let stop = AtomicBool::new(true);
        let error = write_all(&mut sink, b"abc", &stop, Duration::from_secs(5)).expect_err("a stop");

        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        assert!(sink.got.is_empty());
    }

    #[test]
    fn a_stop_ends_a_wait_to_write_within_a_moment() {
        let mut sink = Taking::new(std::iter::repeat_with(would_block).take(10_000));

        assert_stopped_within_a_moment(|cancel| {
            write_all(&mut sink, b"abc", cancel, Duration::from_secs(60)).expect_err("a stop")
        });
    }

    #[test]
    fn a_sink_that_takes_no_byte_and_does_not_wait_is_a_lost_connection() {
        let mut sink = Taking::new([Ok(2), Ok(0)]);
        let error = write_all(&mut sink, b"abcdef", &AtomicBool::new(false), Duration::from_secs(5)).expect_err("lost");

        assert_eq!(error.kind(), io::ErrorKind::ConnectionAborted);
    }

    #[test]
    fn a_failure_of_a_write_is_given_as_it_is_and_an_empty_write_asks_nothing() {
        let mut sink = Taking::new([Err(io::ErrorKind::BrokenPipe.into())]);
        let none = AtomicBool::new(false);

        write_all(&mut sink, b"", &none, Duration::from_secs(5)).expect("nothing to write");

        let error = write_all(&mut sink, b"abc", &none, Duration::from_secs(5)).expect_err("a failure");

        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
    }

    #[test]
    fn a_flush_waits_while_the_sink_would_block_and_times_out_when_it_never_stops() {
        let none = AtomicBool::new(false);
        let mut sink = Taking::new([would_block(), would_block()]);

        flush(&mut sink, &none, Duration::from_secs(5)).expect("flushed");

        let mut sink = Taking::new(std::iter::repeat_with(would_block).take(10_000));
        let error = flush(&mut sink, &none, Duration::from_millis(60)).expect_err("a timeout");

        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    }
}
