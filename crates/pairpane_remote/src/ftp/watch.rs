//! Wall-clock limits on what a connection waits for, and the way to end a connection that is in use.
//!
//! The limits of a socket (`SO_RCVTIMEO`) are limits of one read: a server (or something between us and it) that sends a
//! byte just before each one runs out keeps a reply, a greeting or a listing going for as long as it likes, and the library
//! reads a reply byte by byte. So every wait that has an end in time (the opening of a connection, an exchange on the
//! control connection, a listing) is watched: it gets a deadline, and when the deadline passes the connection is shut down
//! from outside (`shutdown(Both)` on a copy of the socket), which makes what is blocked on it return at once; on Windows
//! that does not end a read that already waits, so the I/O pending on the socket is cancelled too (see
//! `win_cancel`). The call that was cut then says it timed out and the connection is not used again.
//!
//! One thread serves every watch of the process (started with the first one); it sleeps until the nearest deadline. A watch
//! costs a lock, and a notification when it is the nearest one, not a thread.

use std::collections::HashMap;
use std::net::{Shutdown, TcpStream};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::Instant;

/// The sockets of one connection that a watch (or the site, on a disconnect) shuts down: the control connection and the
/// data connection of the transfer in progress, if there is one.
pub(super) struct Cut {
    control: TcpStream,
    data: Mutex<Option<TcpStream>>,
}

impl Cut {
    /// For the control connection `control` (a copy of its socket; the original is the connection's own).
    pub(super) fn new(control: TcpStream) -> Self {
        Self {
            control,
            data: Mutex::new(None),
        }
    }

    /// A data connection was opened (`copy` is a copy of its socket): the next shutdown reaches it too.
    pub(super) fn set_data(&self, copy: TcpStream) {
        *self.data() = Some(copy);
    }

    /// The transfer is over: the copy of its socket is let go, so that closing the transfer closes the connection.
    pub(super) fn clear_data(&self) {
        *self.data() = None;
    }

    /// Ends the connection at once: what waits on it fails.
    pub(super) fn shutdown(&self) {
        let _ = self.control.shutdown(Shutdown::Both);

        // On Windows a read that already waits is not ended by the shutdown. The data connection does not block (see `poll`),
        // so there is nothing pending on it to cancel. The shutdown must stay before the cancel: a cancelled read may fail as
        // `Interrupted`, which the standard library's buffered reads retry, and only a socket already shut down makes that
        // retry end at once.
        #[cfg(windows)]
        super::win_cancel::abort_io(&self.control);

        if let Some(data) = self.data().as_ref() {
            let _ = data.shutdown(Shutdown::Both);
        }
    }

    fn data(&self) -> MutexGuard<'_, Option<TcpStream>> {
        self.data.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

struct Entry {
    deadline: Instant,
    cut: Arc<Cut>,
}

#[derive(Default)]
struct Watches {
    next: u64,
    entries: HashMap<u64, Entry>,
}

impl Watches {
    /// The nearest deadline of the watches that are running.
    fn earliest(&self) -> Option<Instant> {
        self.entries.values().map(|entry| entry.deadline).min()
    }

    /// Whether the timer must be woken for a watch that has `deadline`, when the nearest deadline of the others is `earliest`:
    /// only when it would sleep past it (or has nothing to wait for). A later deadline is reached by the timer anyway, and
    /// one that is moved later or ended is found out by the timer when it wakes at the old one.
    fn wakes(earliest: Option<Instant>, deadline: Instant) -> bool {
        earliest.is_none_or(|earliest| deadline < earliest)
    }
}

struct Timer {
    watches: Mutex<Watches>,
    wake: Condvar,
}

impl Timer {
    fn lock(&self) -> MutexGuard<'_, Watches> {
        self.watches.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Shuts down the connections whose deadline passed, and sleeps until the next one (or until a watch is added).
    fn run(&self) {
        let mut watches = self.lock();

        loop {
            let now = Instant::now();
            let late: Vec<u64> = watches
                .entries
                .iter()
                .filter(|(_, entry)| entry.deadline <= now)
                .map(|(id, _)| *id)
                .collect();

            if !late.is_empty() {
                // Taken out under the lock: a watch that is gone from it has fired, whether or not the shutdown is done.
                let cuts: Vec<Arc<Cut>> = late
                    .iter()
                    .filter_map(|id| watches.entries.remove(id))
                    .map(|entry| entry.cut)
                    .collect();

                drop(watches);

                for cut in cuts {
                    cut.shutdown();
                }

                watches = self.lock();

                continue;
            }

            watches = match watches.earliest() {
                Some(next) => {
                    self.wake
                        .wait_timeout(watches, next.saturating_duration_since(now))
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .0
                }
                None => self.wake.wait(watches).unwrap_or_else(|poisoned| poisoned.into_inner()),
            };
        }
    }
}

fn timer() -> &'static Arc<Timer> {
    static TIMER: OnceLock<Arc<Timer>> = OnceLock::new();

    TIMER.get_or_init(|| {
        let timer = Arc::new(Timer {
            watches: Mutex::new(Watches::default()),
            wake: Condvar::new(),
        });
        let thread = Arc::clone(&timer);

        // If the thread cannot start, nothing is watched on the clock: the limits of the control sockets still end each read
        // and the waits for data end by their own limit, but a reply that comes a byte at a time is no longer cut short.
        if std::thread::Builder::new()
            .name("pairpane-ftp-watch".to_owned())
            .spawn(move || thread.run())
            .is_err()
        {
            tracing::warn!(
                "the clock that limits the FTP connections could not start; only the limits of single reads apply"
            );
        }

        timer
    })
}

/// A watch on a connection: it is shut down when `deadline` passes, unless the watch is ended first.
pub(super) fn start(cut: &Arc<Cut>, deadline: Instant) -> Watch {
    let timer = timer();
    let mut watches = timer.lock();
    let id = watches.next;
    let wake = Watches::wakes(watches.earliest(), deadline);

    watches.next += 1;
    watches.entries.insert(
        id,
        Entry {
            deadline,
            cut: Arc::clone(cut),
        },
    );

    drop(watches);

    if wake {
        timer.wake.notify_one();
    }

    Watch { id }
}

/// A running watch. Dropping it ends it.
#[must_use = "a watch that is dropped at once watches nothing"]
pub(super) struct Watch {
    id: u64,
}

impl Watch {
    /// Moves the deadline (the next step of something that has several, each with its own).
    pub(super) fn extend(&self, deadline: Instant) {
        let timer = timer();
        let mut watches = timer.lock();
        let wake = Watches::wakes(watches.earliest(), deadline);

        if let Some(entry) = watches.entries.get_mut(&self.id) {
            entry.deadline = deadline;

            drop(watches);

            if wake {
                timer.wake.notify_one();
            }
        }
    }

    /// Ends the watch; whether it fired first: the connection was shut down (or is being), and is not to be used again.
    pub(super) fn end(self) -> bool {
        timer().lock().entries.remove(&self.id).is_none()
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        timer().lock().entries.remove(&self.id);
    }
}

#[cfg(test)]
pub(in crate::ftp) mod tests {
    use std::io::Read;
    use std::net::TcpListener;
    use std::time::Duration;

    use super::*;

    /// A connected pair of sockets, and the cut of the first.
    pub(in crate::ftp) fn pair() -> (TcpStream, TcpStream, Arc<Cut>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("a port");
        let client = TcpStream::connect(listener.local_addr().expect("an address")).expect("connected");
        let (server, _) = listener.accept().expect("accepted");
        let cut = Arc::new(Cut::new(client.try_clone().expect("a copy")));

        (client, server, cut)
    }

    #[test]
    fn a_read_that_is_blocked_ends_when_the_deadline_passes() {
        let (mut client, _server, cut) = pair();
        let started = Instant::now();
        let watch = start(&cut, started + Duration::from_millis(150));
        let read = client.read(&mut [0_u8; 1]);

        assert!(matches!(read, Ok(0) | Err(_)), "{read:?}");
        assert!(started.elapsed() < Duration::from_secs(3), "{:?}", started.elapsed());
        assert!(watch.end(), "it fired");
    }

    #[test]
    fn a_watch_that_is_ended_in_time_cuts_nothing() {
        let (mut client, mut server, cut) = pair();
        let watch = start(&cut, Instant::now() + Duration::from_millis(100));

        assert!(!watch.end());

        std::thread::sleep(Duration::from_millis(300));
        std::io::Write::write_all(&mut server, b"x").expect("sent");

        let mut byte = [0_u8; 1];

        client.read_exact(&mut byte).expect("the connection is whole");
    }

    #[test]
    fn a_deadline_that_is_moved_is_the_one_that_counts() {
        let (mut client, _server, cut) = pair();
        let started = Instant::now();
        let watch = start(&cut, started + Duration::from_secs(60));

        watch.extend(started + Duration::from_millis(150));

        let _ = client.read(&mut [0_u8; 1]);

        assert!(started.elapsed() < Duration::from_secs(3), "{:?}", started.elapsed());
        assert!(watch.end());
    }

    #[test]
    fn the_timer_is_woken_only_for_a_deadline_that_is_nearer_than_the_ones_it_waits_for() {
        let now = Instant::now();
        let later = now + Duration::from_secs(5);

        assert!(Watches::wakes(None, later), "it waits for nothing");
        assert!(Watches::wakes(Some(later), now), "a nearer deadline");
        assert!(!Watches::wakes(Some(now), later), "a later deadline");
        assert!(!Watches::wakes(Some(now), now), "the same deadline");
    }

    #[test]
    fn the_data_connection_is_cut_with_the_control_connection() {
        let (_client, _server, cut) = pair();
        let (mut data, _far) = {
            let listener = TcpListener::bind(("127.0.0.1", 0)).expect("a port");
            let data = TcpStream::connect(listener.local_addr().expect("an address")).expect("connected");

            (data, listener.accept().expect("accepted").0)
        };

        cut.set_data(data.try_clone().expect("a copy"));
        cut.shutdown();

        assert!(matches!(data.read(&mut [0_u8; 1]), Ok(0) | Err(_)));
    }
}
