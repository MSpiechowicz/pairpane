//! Only a few connects are set up at once. A connect that waits for its turn while the ones ahead of it wait for the user
//! (a question about a host key stops the clock of a handshake) says the others are busy: the server it asked for was not
//! slow, and nothing was sent to it.

use std::io::ErrorKind;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use pretty_assertions::assert_eq;

use super::{Harness, assert_fixed, quick};
use crate::test_server::Settings;
use crate::{AgentSource, HostKeyPrompt, Timeouts, UnknownHost};

/// A prompt that waits for the test to let it answer (yes), and counts the ones that wait.
struct Gate {
    waiting: AtomicUsize,
    open: Mutex<bool>,
    changed: Condvar,
}

impl Gate {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            waiting: AtomicUsize::new(0),
            open: Mutex::new(false),
            changed: Condvar::new(),
        })
    }

    fn release(&self) {
        *self.open.lock().expect("open") = true;

        self.changed.notify_all();
    }
}

impl HostKeyPrompt for Gate {
    fn trust_new(&self, _: &UnknownHost) -> bool {
        self.waiting.fetch_add(1, Ordering::SeqCst);

        let mut open = self.open.lock().expect("open");

        while !*open {
            open = self.changed.wait(open).expect("open");
        }

        true
    }
}

#[test]
fn a_connect_that_cannot_get_its_turn_in_time_says_that_others_are_busy() {
    let wait = Duration::from_millis(500);
    let h = Harness::with(
        Settings::default(),
        Timeouts {
            handshake: wait,
            ..quick()
        },
        AgentSource::None,
    );
    let target = h.target();
    let gate = Gate::new();
    let (h, target) = (&h, &target);

    thread::scope(|scope| {
        let asking = [0, 1].map(|_| {
            let gate = Arc::clone(&gate);

            scope.spawn(move || h.pool.connect(target, None, gate))
        });

        // Both places are taken by connects that wait for the user.
        let started = Instant::now();

        while gate.waiting.load(Ordering::SeqCst) < 2 {
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "the questions were not asked"
            );
            thread::sleep(Duration::from_millis(5));
        }

        let started = Instant::now();
        let error = h.connect_with(target, None).expect_err("no turn");

        assert_eq!(error.kind(), ErrorKind::QuotaExceeded);
        assert_eq!(error.to_string(), "other connections are still being set up; try again");
        assert_fixed(&error, h.server.addr);
        assert!(
            started.elapsed() >= wait - Duration::from_millis(100),
            "{:?}",
            started.elapsed()
        );
        assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());

        // The answers come: the connects that were asking go on.
        gate.release();

        for join in asking {
            join.join().expect("a result").expect("connected");
        }
    });
}
