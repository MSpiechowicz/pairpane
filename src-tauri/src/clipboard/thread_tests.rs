//! Tests of the clipboard thread: it starts late, keeps its clipboard, and does not wait for a clipboard that does not
//! answer.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use super::backend::{Backend, Failure};
use super::fake::{Fake, Written};
use super::thread::{ClipboardThread, Open, Step, Watching};

/// A thread whose clipboard is the fake, with a count of how many times the clipboard was opened.
fn counting(fake: &Fake) -> (ClipboardThread, Arc<AtomicUsize>) {
    let opened = Arc::new(AtomicUsize::new(0));
    let (count, clipboard) = (Arc::clone(&opened), fake.clone());
    let thread = ClipboardThread::new(Arc::new(move || {
        count.fetch_add(1, Ordering::SeqCst);

        Ok(Box::new(clipboard.clone()) as Box<dyn Backend>)
    }));

    (thread, opened)
}

#[test]
fn the_clipboard_is_not_opened_before_it_is_used() {
    let (_thread, opened) = counting(&Fake::default());

    assert_eq!(opened.load(Ordering::SeqCst), 0);
}

#[test]
fn the_clipboard_is_opened_once_and_used_on_a_thread_of_its_own() {
    let fake = Fake::holding_text("hello");
    let (thread, opened) = counting(&fake);

    let first = thread
        .run(|clipboard| Ok((clipboard.text()?, std::thread::current().name().map(str::to_owned))))
        .expect("answered");
    let second = thread
        .run(|clipboard| Ok(std::thread::current().name().map(str::to_owned).zip(clipboard.text()?)))
        .expect("answered");

    assert_eq!(first, (Some("hello".to_owned()), Some("clipboard".to_owned())));
    assert_eq!(second, Some(("clipboard".to_owned(), "hello".to_owned())));
    assert_eq!(opened.load(Ordering::SeqCst), 1, "kept, not opened for every use");
}

#[test]
fn a_clipboard_that_would_not_open_is_tried_again_by_the_next_use() {
    let opens = Arc::new(AtomicUsize::new(0));
    let (count, fake) = (Arc::clone(&opens), Fake::holding_text("late"));
    let thread = ClipboardThread::new(Arc::new(move || {
        if count.fetch_add(1, Ordering::SeqCst) == 0 {
            return Err(Failure::Unavailable);
        }

        Ok(Box::new(fake.clone()) as Box<dyn Backend>)
    }));

    let first = thread.run(|clipboard| clipboard.text());
    let second = thread.run(|clipboard| clipboard.text());

    assert_eq!(first, Err(Failure::Unavailable));
    assert_eq!(second, Ok(Some("late".to_owned())));
}

#[test]
fn a_caller_is_not_kept_waiting_by_a_clipboard_that_does_not_answer() {
    let fake = Fake::default();
    fake.state().slow = Duration::from_millis(400);
    let thread = ClipboardThread::new(Arc::new({
        let fake = fake.clone();
        move || Ok(Box::new(fake.clone()) as Box<dyn Backend>)
    }))
    .waiting(Duration::from_millis(50));

    let answer = thread.run(|clipboard| clipboard.set_text("slow", false));

    assert_eq!(answer, Err(Failure::TimedOut));
}

#[test]
fn a_job_that_panics_does_not_end_the_clipboard() {
    let fake = Fake::holding_text("still here");
    let thread = fake.thread();

    let crashed = thread.run(|_| -> Result<(), Failure> { panic!("a job that fails") });
    let next = thread.run(|clipboard| clipboard.text());

    assert_eq!(crashed, Err(Failure::Failed));
    assert_eq!(next, Ok(Some("still here".to_owned())));
}

/// A thread whose clipboard is a fake that writes slowly, with a caller that does not wait long.
fn slow_thread(fake: &Fake, wait: Duration) -> Arc<ClipboardThread> {
    fake.state().slow = Duration::from_millis(400);
    let clipboard = fake.clone();

    Arc::new(ClipboardThread::new(Arc::new(move || Ok(Box::new(clipboard.clone()) as Box<dyn Backend>))).waiting(wait))
}

#[test]
fn a_job_whose_caller_gave_up_while_it_waited_in_the_queue_is_not_run() {
    let fake = Fake::default();
    let thread = slow_thread(&fake, Duration::from_millis(100));
    let running = {
        let thread = Arc::clone(&thread);

        std::thread::spawn(move || thread.run(|clipboard| clipboard.set_text("running", false)))
    };
    std::thread::sleep(Duration::from_millis(50));

    // Queued behind the slow write, and given up by the caller (it waits 100 ms) long before it comes to run.
    let queued = thread.run(|clipboard| clipboard.set_text("queued", false));
    let first = running.join().expect("no panic");
    std::thread::sleep(Duration::from_millis(500));

    assert_eq!((first, queued), (Err(Failure::TimedOut), Err(Failure::TimedOut)));
    assert_eq!(fake.written(), [Written::Text("running".to_owned())]);
}

#[test]
fn a_job_that_is_no_longer_wanted_when_its_turn_comes_is_not_run() {
    let fake = Fake::default();
    let thread = fake.thread();

    let answer = thread.run_with(|| false, "unwanted", |clipboard, text| clipboard.set_text(text, false));

    assert_eq!(answer, Err(Failure::Withdrawn));
    assert_eq!(fake.written(), []);
}

#[test]
fn a_thread_that_is_busy_and_has_a_job_waiting_refuses_the_next_at_once() {
    let fake = Fake::default();
    // A caller that waits long, and writes that are slow: the first runs, the second waits, the third finds no room.
    fake.state().slow = Duration::from_millis(600);
    let clipboard = fake.clone();
    let thread = Arc::new(ClipboardThread::new(Arc::new(move || {
        Ok(Box::new(clipboard.clone()) as Box<dyn Backend>)
    })));
    let callers: Vec<_> = ["first", "second"]
        .into_iter()
        .map(|text| {
            let thread = Arc::clone(&thread);
            let caller = std::thread::spawn(move || thread.run(move |clipboard| clipboard.set_text(text, false)));
            std::thread::sleep(Duration::from_millis(100));

            caller
        })
        .collect();

    let started = std::time::Instant::now();
    let third = thread.run(|clipboard| clipboard.set_text("third", false));

    assert_eq!(third, Err(Failure::Busy));
    assert!(
        started.elapsed() < Duration::from_millis(300),
        "refused without waiting"
    );
    for caller in callers {
        assert_eq!(caller.join().expect("no panic"), Ok(()));
    }
    assert_eq!(
        fake.written(),
        [Written::Text("first".to_owned()), Written::Text("second".to_owned())]
    );
}

#[test]
fn reading_is_waited_for_longer_than_a_write() {
    let fake = Fake::holding_text("big");
    fake.state().slow_read = Duration::from_millis(200);
    let clipboard = fake.clone();
    let thread = ClipboardThread::new(Arc::new(move || Ok(Box::new(clipboard.clone()) as Box<dyn Backend>)))
        .waiting(Duration::from_millis(50))
        .reading(Duration::from_secs(5));

    let write_wait = thread.run(|clipboard| clipboard.text());
    let read = thread.read(|clipboard| clipboard.text());

    assert_eq!(write_wait, Err(Failure::TimedOut));
    assert_eq!(read, Ok(Some("big".to_owned())));
}

#[test]
fn what_a_caller_that_stopped_waiting_wanted_written_is_not_held_by_the_queue() {
    let fake = Fake::default();
    fake.state().slow = Duration::from_millis(600);
    let clipboard = fake.clone();
    let thread = ClipboardThread::new(Arc::new(move || Ok(Box::new(clipboard.clone()) as Box<dyn Backend>)))
        .waiting(Duration::from_millis(50));
    // The payloads are counted: this is one of them, and every call that holds one of its own holds a clone.
    let payload = Arc::new(());

    // The first runs and is stuck in its slow write, the second waits for the thread and its caller gives up, and the
    // rest find the queue full.
    let answers: Vec<_> = (0..5)
        .map(|_| {
            thread.run_with(
                || true,
                Arc::clone(&payload),
                |clipboard, _written| clipboard.set_text("slow", false),
            )
        })
        .collect();

    assert_eq!(
        answers,
        [
            Err(Failure::TimedOut),
            Err(Failure::TimedOut),
            Err(Failure::Busy),
            Err(Failure::Busy),
            Err(Failure::Busy)
        ]
    );
    // Only the write that is running holds one, not the job that waits behind it.
    assert_eq!(Arc::strong_count(&payload), 2);

    std::thread::sleep(Duration::from_millis(900));
    assert_eq!(Arc::strong_count(&payload), 1);
    assert_eq!(
        fake.written(),
        [Written::Text("slow".to_owned())],
        "the queued job was not run"
    );
}

#[test]
fn a_payload_is_given_to_the_work_that_runs() {
    let fake = Fake::default();
    let thread = fake.thread();

    let answer = thread.run_with(
        || true,
        "hello".to_owned(),
        |clipboard, text| clipboard.set_text(&text, false),
    );

    assert_eq!(answer, Ok(()));
    assert_eq!(fake.written(), [Written::Text("hello".to_owned())]);
}

/// A watch that counts its ticks, takes `each` to look, and stops at the `limit`-th. With a `fake`, every tick asks it for
/// its change number, as a watch of the clipboard does.
struct Counting {
    ticks: Arc<AtomicUsize>,
    limit: usize,
    each: Duration,
    fake: Option<Fake>,
}

impl Watching for Counting {
    fn tick(&mut self, clipboard: &mut dyn Open) -> Step {
        if self.fake.is_some() {
            clipboard.backend().and_then(|backend| backend.probe()).ok();
        }
        std::thread::sleep(self.each);

        if self.ticks.fetch_add(1, Ordering::SeqCst) + 1 >= self.limit {
            Step::Stop
        } else {
            Step::Again(Duration::from_millis(5))
        }
    }
}

fn watching(ticks: &Arc<AtomicUsize>, limit: usize, each: Duration, fake: Option<Fake>) -> Box<Counting> {
    Box::new(Counting {
        ticks: Arc::clone(ticks),
        limit,
        each,
        fake,
    })
}

/// Waits (a few seconds at the most) until `done` is true.
fn until(done: impl Fn() -> bool) -> bool {
    for _ in 0..500 {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    false
}

#[test]
fn watch_ticks_and_stops() {
    let thread = Fake::default().thread();
    let ticks = Arc::new(AtomicUsize::new(0));

    thread.watch(watching(&ticks, 3, Duration::ZERO, None));
    assert!(until(|| ticks.load(Ordering::SeqCst) == 3), "it ticks");
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(ticks.load(Ordering::SeqCst), 3, "and stops when it says so");

    // A watch can be installed again once the last one is over.
    thread.watch(watching(&ticks, 5, Duration::ZERO, None));
    assert!(until(|| ticks.load(Ordering::SeqCst) == 5));
}

/// A watch that is over (its link is gone) once `gone` is raised.
struct Linked {
    ticks: Arc<AtomicUsize>,
    gone: Arc<AtomicBool>,
}

impl Watching for Linked {
    fn tick(&mut self, _clipboard: &mut dyn Open) -> Step {
        if self.gone.load(Ordering::SeqCst) {
            return Step::Stop;
        }
        self.ticks.fetch_add(1, Ordering::SeqCst);

        Step::Again(Duration::from_millis(2))
    }
}

fn linked(ticks: &Arc<AtomicUsize>, gone: &Arc<AtomicBool>) -> Box<Linked> {
    Box::new(Linked {
        ticks: Arc::clone(ticks),
        gone: Arc::clone(gone),
    })
}

#[test]
fn a_watch_that_is_installed_while_one_runs_waits_for_it_to_stop() {
    let thread = Fake::default().thread();
    let (first, second) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let gone = Arc::new(AtomicBool::new(false));

    thread.watch(linked(&first, &gone));
    assert!(until(|| first.load(Ordering::SeqCst) > 2));
    thread.watch(linked(&second, &Arc::default()));
    std::thread::sleep(Duration::from_millis(100));

    assert_eq!(second.load(Ordering::SeqCst), 0, "the one that runs is not cut short");
}

#[test]
fn the_watch_of_a_link_that_started_anew_takes_over_from_the_one_of_the_old_link() {
    let thread = Fake::default().thread();
    let (old, new) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let gone = Arc::new(AtomicBool::new(false));

    thread.watch(linked(&old, &gone));
    assert!(until(|| old.load(Ordering::SeqCst) > 2));

    // The link restarts: its new watch is installed while the old one still runs, and then the old one finds its link gone.
    thread.watch(linked(&new, &Arc::default()));
    gone.store(true, Ordering::SeqCst);

    assert!(until(|| new.load(Ordering::SeqCst) > 2), "the new link is watched");
    let old_ticks = old.load(Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(old.load(Ordering::SeqCst), old_ticks, "and the old one is over");
}

#[test]
fn installing_a_watch_does_not_take_the_place_of_a_job_in_the_queue() {
    let fake = Fake::default();
    fake.state().slow = Duration::from_millis(300);
    let thread = fake.thread();

    let running = Fake::start_slow_write(&thread);

    // The thread is busy with a write and has nothing waiting: the place in the queue is still free for a received clipboard.
    thread.watch(watching(&Arc::default(), 1, Duration::ZERO, None));
    let queued = thread.run(|clipboard| clipboard.set_text("next", false));

    assert_eq!(queued, Ok(()));
    assert_eq!(running.join().expect("joined"), Ok(()));
    assert_eq!(fake.written().len(), 2);
}

#[test]
fn no_watch_no_probe() {
    let fake = Fake::numbered();
    let thread = fake.thread();

    // Jobs run, and nothing asks the clipboard about its change number or its marks by itself.
    assert_eq!(thread.run(|clipboard| clipboard.text()), Ok(None));
    std::thread::sleep(Duration::from_millis(150));

    let state = fake.state();
    assert_eq!((state.probes, state.concealment_checks, state.reads), (0, 0, 1));
}

#[test]
fn a_watch_that_has_nothing_to_look_at_never_opens_the_clipboard() {
    let opened = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&opened);
    let thread = ClipboardThread::new(Arc::new(move || {
        count.fetch_add(1, Ordering::SeqCst);

        Ok(Box::new(Fake::default()) as Box<dyn Backend>)
    }));
    let ticks = Arc::new(AtomicUsize::new(0));

    // This tick does not ask for the clipboard, as a watch with no device does not.
    thread.watch(watching(&ticks, 2, Duration::ZERO, None));

    assert!(until(|| ticks.load(Ordering::SeqCst) == 2));
    assert_eq!(opened.load(Ordering::SeqCst), 0);
}

#[test]
fn tick_never_takes_queue_slot() {
    let fake = Fake::numbered();
    let thread = fake.thread();
    let ticks = Arc::new(AtomicUsize::new(0));
    // Looks all the time, and each look takes a while.
    thread.watch(watching(
        &ticks,
        1_000_000,
        Duration::from_millis(20),
        Some(fake.clone()),
    ));
    assert!(until(|| ticks.load(Ordering::SeqCst) > 1));

    // Every job finds room: a tick is not a job waiting in the queue, so none is refused as busy.
    for number in 0..10 {
        let text = format!("text {number}");
        let answered = thread.run(move |clipboard| clipboard.set_text(&text, false));

        assert_eq!(answered, Ok(()), "job {number}");
    }
    assert_eq!(fake.written().len(), 10);
    assert!(fake.state().probes > 1, "and the watch went on looking");
}

#[test]
fn watches_installed_while_the_thread_is_busy_leave_one_nudge_waiting() {
    let fake = Fake::default();
    fake.state().slow = Duration::from_millis(300);
    let thread = fake.thread();
    let running = Fake::start_slow_write(&thread);

    // The thread cannot take a nudge while it writes: a caller that keeps installing watches does not pile them up.
    for _ in 0..200 {
        thread.watch(watching(&Arc::default(), 1, Duration::ZERO, None));
    }
    assert_eq!(thread.nudges(), 1);

    // Once the thread took it, the next watch is nudged again, and is taken up.
    assert_eq!(running.join().expect("joined"), Ok(()));
    let ticks = Arc::new(AtomicUsize::new(0));
    assert!(until(|| thread.nudges() == 1 && fake.state().written.len() == 1));
    std::thread::sleep(Duration::from_millis(50));
    thread.watch(watching(&ticks, 1, Duration::ZERO, None));

    assert!(until(|| ticks.load(Ordering::SeqCst) == 1), "the watch is taken up");
    assert_eq!(thread.nudges(), 2);
}
