//! Tests of the watch asking about a clipboard that is too large to be sent by itself: once for each, and never again for one
//! that was asked about.

use std::sync::atomic::AtomicU64;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use pairpane_core::model::ClipKind;
use pairpane_core::view::thumb::Picture;

use super::{Devices, LAPTOP, Stand, big_text};
use crate::clipboard::announce::Announce;
use crate::clipboard::ask::{Asks, MEMORY};
use crate::clipboard::deliver::Delivery;
use crate::clipboard::fake::{Told, until};
use crate::clipboard::watch::{MAX_PNG, MAX_TEXT};

/// A picture that does not shrink: noise, so its PNG is as large as its pixels.
fn noise(width: u32, height: u32) -> Picture {
    let mut state = 0x2545_f491_u32;
    let rgba = (0..width * height * 4)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);

            state.to_le_bytes()[3]
        })
        .collect();

    Picture { width, height, rgba }
}

#[test]
fn large_asks_once() {
    let mut stand = Stand::numbered("old").started();

    stand.fake.copy_text(&big_text());
    stand.tick();
    stand.tick();
    // Copied again, the same: still one question.
    stand.fake.copy_text(&big_text());
    stand.tick();

    assert_eq!(stand.offered(), []);
    let asked = stand.told.asked();
    assert_eq!(asked.len(), 1);
    assert_eq!(
        (asked[0].content, asked[0].bytes, asked[0].devices.clone()),
        (ClipKind::Text, MAX_TEXT + 1, vec!["Laptop".to_owned()])
    );
}

#[test]
fn a_clipboard_just_under_the_limit_is_sent_without_asking() {
    let mut stand = Stand::numbered("old").started();

    stand
        .fake
        .copy_text(&"y".repeat(usize::try_from(MAX_TEXT).expect("a size")));
    stand.tick();

    assert_eq!(stand.offered().len(), 1);
    assert_eq!(stand.told.asked(), []);
}

#[test]
fn a_large_picture_is_asked_about_by_the_size_of_its_png() {
    let mut stand = Stand::numbered("old").started();

    stand.fake.copy_image(noise(2048, 1100));
    stand.tick();

    assert_eq!(stand.offered(), []);
    let asked = stand.told.asked();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].content, ClipKind::Image);
    assert!(asked[0].bytes > MAX_PNG, "{}", asked[0].bytes);
}

#[test]
fn declined_never_asked_again() {
    let mut stand = Stand::numbered("old").started();

    stand.fake.copy_text(&big_text());
    stand.tick();
    stand.fake.copy_text("small");
    stand.tick();
    // The large item comes back: it is neither sent nor asked about again.
    stand.fake.copy_text(&big_text());
    stand.tick();

    assert_eq!(stand.told.asked().len(), 1);
    assert_eq!(stand.texts(), ["small"]);
}

#[test]
fn change_drops_ask() {
    let mut stand = Stand::numbered("old").started();
    stand.fake.copy_text(&big_text());
    stand.tick();
    let id = stand.told.asked()[0].id;
    assert!(stand.told.gone().is_empty());

    stand.fake.copy_text("something else");
    stand.tick();

    assert_eq!(stand.told.gone(), [id]);
}

#[test]
fn the_same_large_item_copied_again_keeps_its_question() {
    let mut stand = Stand::numbered("old").started();
    stand.fake.copy_text(&big_text());
    stand.tick();

    stand.fake.copy_text(&big_text());
    stand.tick();

    assert!(stand.told.gone().is_empty());
}

#[test]
fn the_memory_of_what_was_asked_is_bounded() {
    let asks = Asks::inline(Arc::new(Told::default()));
    let devices = || vec!["Laptop".to_owned()];

    for fingerprint in 0..=MEMORY as u64 {
        assert!(asks.ask(fingerprint, ClipKind::Text, 1, devices(), || true));
    }

    assert!(
        !asks.ask(MEMORY as u64, ClipKind::Text, 1, devices(), || true),
        "a recent one is remembered"
    );
    assert!(
        asks.ask(0, ClipKind::Text, 1, devices(), || true),
        "the oldest is forgotten"
    );
}

#[test]
fn only_the_open_question_can_be_taken_and_only_once() {
    let told = Arc::new(Told::default());
    let asks = Asks::inline(told.clone());
    asks.ask(1, ClipKind::Text, 5, vec!["Laptop".to_owned()], || true);
    asks.ask(2, ClipKind::Image, 6, vec!["Laptop".to_owned()], || true);
    let (first, second) = (told.asked()[0].id, told.asked()[1].id);

    assert_eq!(told.gone(), [first], "a new question closes the one before");
    assert_eq!(asks.take(first), None);
    let taken = asks.take(second).expect("the open one");
    assert_eq!((taken.fingerprint, taken.kind, taken.bytes), (2, ClipKind::Image, 6));
    assert_eq!(asks.take(second), None);
    assert_eq!(told.gone(), [first, second]);
}

/// Tells what happened to the questions in the order the user is told it, and takes its time to tell a new question.
#[derive(Default)]
struct Slowly {
    told: Mutex<Vec<String>>,
}

impl Slowly {
    fn told(&self) -> Vec<String> {
        self.told.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn say(&self, what: &str) {
        self.told
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(what.to_owned());
    }
}

impl Announce for Slowly {
    fn received(&self, _device: &str, _content: ClipKind) {}

    fn asked(&self, _id: u64, _content: ClipKind, _bytes: u64, _devices: &[String]) {
        std::thread::sleep(Duration::from_millis(150));
        self.say("asked");
    }

    fn ask_gone(&self, _id: u64) {
        self.say("gone");
    }
}

fn delivery(announce: Arc<Slowly>) -> Arc<Delivery> {
    let hub = Arc::new(Devices {
        targets: Mutex::new(Some(vec![LAPTOP.parse().expect("a node id")])),
        offered: Mutex::default(),
    });

    Arc::new(Delivery {
        hub,
        asks: Arc::new(Asks::new(announce)),
        generation: AtomicU64::new(0),
    })
}

fn hand_over_big(delivery: &Delivery, generation: u64) {
    let targets = [LAPTOP.parse().expect("a node id")];
    let content = pairpane_link::ClipContent::Text(big_text());

    delivery.hand_over(content, ClipKind::Text, 7, &targets, generation);
}

#[test]
fn a_question_is_not_opened_for_a_clipboard_the_watch_has_let_go_of() {
    let told = Arc::new(Told::default());
    let asks = Asks::inline(told.clone());

    assert!(!asks.ask(1, ClipKind::Text, 5, vec!["Laptop".to_owned()], || false));
    assert_eq!(told.asked(), []);
    assert!(
        asks.ask(1, ClipKind::Text, 5, vec!["Laptop".to_owned()], || true),
        "and it is not remembered as asked about"
    );
}

#[test]
fn a_superseded_content_that_comes_to_ask_late_is_not_asked_about() {
    let told = Arc::new(Slowly::default());
    let delivery = delivery(told.clone());
    let generation = delivery.supersede();

    delivery.closed();
    hand_over_big(&delivery, generation);

    assert_eq!(told.told(), Vec::<String>::new());
}

#[test]
fn a_question_that_is_closed_while_it_is_being_told_is_closed_after_it_was_told() {
    let told = Arc::new(Slowly::default());
    let delivery = delivery(told.clone());
    let generation = delivery.supersede();

    let asking = {
        let delivery = Arc::clone(&delivery);

        std::thread::spawn(move || hand_over_big(&delivery, generation))
    };
    // The question is open and is being told; the clipboard changes right now.
    std::thread::sleep(Duration::from_millis(50));
    delivery.closed();
    asking.join().expect("joined");

    // Told by a thread of its own, one after the other, in the order the questions changed in.
    assert!(until(|| told.told().len() == 2), "{:?}", told.told());
    assert_eq!(
        told.told(),
        ["asked", "gone"],
        "or the card would be shown after it was closed"
    );
}

/// Tells like [`Slowly`], but its first telling of a question waits until it is let go (a notification daemon that hangs).
struct Hung {
    gate: Mutex<Option<Receiver<()>>>,
    told: Slowly,
}

impl Announce for Hung {
    fn received(&self, _device: &str, _content: ClipKind) {}

    fn asked(&self, _id: u64, _content: ClipKind, _bytes: u64, _devices: &[String]) {
        let gate = self.gate.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(gate) = gate {
            gate.recv().ok();
        }
        self.told.say("asked");
    }

    fn ask_gone(&self, _id: u64) {
        self.told.say("gone");
    }
}

#[test]
fn a_telling_that_hangs_does_not_stall_the_questions() {
    let (release, gate) = mpsc::channel();
    let told = Arc::new(Hung {
        gate: Mutex::new(Some(gate)),
        told: Slowly::default(),
    });
    let asks = Arc::new(Asks::new(told.clone()));
    let devices = || vec!["Laptop".to_owned()];

    // What the clipboard thread and a command do, while the first telling hangs: they are not kept waiting for it.
    let (done, finished) = mpsc::channel();
    {
        let asks = Arc::clone(&asks);

        std::thread::spawn(move || {
            asks.ask(1, ClipKind::Text, 5, devices(), || true);
            asks.ask(2, ClipKind::Text, 5, devices(), || true);
            asks.clear();
            assert_eq!(asks.take(0), None);
            done.send(()).ok();
        });
    }
    assert!(
        finished.recv_timeout(Duration::from_secs(3)).is_ok(),
        "the questions wait for the telling"
    );
    assert_eq!(told.told.told(), Vec::<String>::new(), "nothing was told yet");

    release.send(()).expect("released");
    assert!(until(|| told.told.told().len() == 4), "{:?}", told.told.told());
    assert_eq!(
        told.told.told(),
        ["asked", "gone", "asked", "gone"],
        "in the order it happened"
    );
}

/// Panics the first time it is told of a question.
struct Panicking {
    first: Mutex<bool>,
    told: Slowly,
}

impl Announce for Panicking {
    fn received(&self, _device: &str, _content: ClipKind) {}

    fn asked(&self, _id: u64, _content: ClipKind, _bytes: u64, _devices: &[String]) {
        let first = std::mem::replace(&mut *self.first.lock().unwrap_or_else(PoisonError::into_inner), false);
        assert!(!first, "the announcer fails once");
        self.told.say("asked");
    }

    fn ask_gone(&self, _id: u64) {
        self.told.say("gone");
    }
}

/// Opens two questions and closes the second, with an announcer that panics at its first telling of a question, and answers
/// what was told.
fn told_by_a_panicking_announcer(make: impl FnOnce(Arc<Panicking>) -> Asks) -> (Arc<Panicking>, Vec<String>) {
    let told = Arc::new(Panicking {
        first: Mutex::new(true),
        told: Slowly::default(),
    });
    let asks = make(told.clone());

    asks.ask(1, ClipKind::Text, 5, vec!["Laptop".to_owned()], || true);
    asks.ask(2, ClipKind::Text, 5, vec!["Laptop".to_owned()], || true);
    asks.clear();
    assert!(until(|| told.told.told().len() == 3), "{:?}", told.told.told());
    let said = told.told.told();

    (told, said)
}

#[test]
fn an_announcer_that_panics_once_does_not_stop_the_tellings_after_it() {
    // The first "asked" is lost; the card of the second is shown and then closed.
    let (_, said) = told_by_a_panicking_announcer(|told| Asks::new(told));

    assert_eq!(said, ["gone", "asked", "gone"]);
}

#[test]
fn a_telling_that_panics_where_it_is_told_by_whoever_changes_the_book_is_lost_alone() {
    // The way the tellings go when the thread that tells them could not be made (or has ended); the book is not poisoned.
    let (_, said) = told_by_a_panicking_announcer(|told| Asks::inline(told));

    assert_eq!(said, ["gone", "asked", "gone"]);
}
