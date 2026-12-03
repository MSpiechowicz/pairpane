//! Tests of the watch being careful with what it reads: a secret that arrives between its questions, what was copied while the
//! choice of the devices was off, what a received clipboard does to what it remembers, a content too large to read, and a
//! picture that is made a PNG off the clipboard thread.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::Duration;

use pairpane_core::view::thumb::Picture;
use pairpane_link::{ClipContent, ClipOrigin, ClipSink, Wanted};

use super::{Devices, LAPTOP, Stand};
use crate::clipboard::ask::Asks;
use crate::clipboard::backend::{Backend, Concealment, TEXT_CAP};
use crate::clipboard::codec::{Unencoded, encode_png};
use crate::clipboard::fake::{CopyDuring, Fake, Told, until};
use crate::clipboard::sink::AppSink;
use crate::clipboard::thread::ClipboardThread;
use crate::clipboard::watch::{Pace, Watch, Work};

fn stands() -> [Stand; 2] {
    [Stand::numbered("old"), Stand::unnumbered("old")]
}

fn pixel() -> Picture {
    Picture {
        width: 1,
        height: 1,
        rgba: vec![1, 2, 3, 255],
    }
}

#[test]
fn a_password_copied_after_its_marks_were_asked_is_never_sent() {
    let mut stand = Stand::unnumbered("old").started();
    // The user copies a password as the content is read (the second read of this tick: the marks were asked before).
    let at = stand.fake.state().reads + 2;
    stand.fake.state().copy_during = Some(CopyDuring {
        read: at,
        text: "hunter2".to_owned(),
        concealment: Concealment::Concealed,
    });

    stand.fake.copy_text("copied before it");
    stand.tick();
    stand.tick();
    stand.tick();

    assert_eq!(stand.offered(), [], "not sent, then or when it is looked at again");
}

#[test]
fn a_change_between_the_hash_and_the_read_is_looked_at_again() {
    let mut stand = Stand::unnumbered("old").started();
    let at = stand.fake.state().reads + 2;
    stand.fake.state().copy_during = Some(CopyDuring {
        read: at,
        text: "second".to_owned(),
        concealment: Concealment::Plain,
    });

    stand.fake.copy_text("first");
    stand.tick();
    assert_eq!(stand.offered(), [], "what was read is not what was hashed");

    stand.tick();
    assert_eq!(stand.texts(), ["second"]);
}

#[test]
fn formatted_text_swapped_between_the_hash_and_the_read_is_not_sent() {
    let mut stand = Stand::unnumbered("old").started();
    {
        let mut state = stand.fake.state();
        (state.text, state.html) = (None, Some("<b>first</b>".to_owned()));
        // The user copies other formatted text after it was hashed and before it is read.
        state.swap_on_take = Some(Box::new(|state| state.html = Some("<b>second</b>".to_owned())));
    }
    stand.tick();

    assert_eq!(stand.offered(), [], "what was read is not what was hashed");
    assert_eq!(stand.told.asked(), []);

    stand.tick();
    assert_eq!(
        stand.offered(),
        [ClipContent::Html {
            html: "<b>second</b>".to_owned(),
            alt: None
        }],
        "it is looked at again, and the one that is there is sent"
    );
}

#[test]
fn a_picture_swapped_between_the_hash_and_the_read_is_not_sent() {
    let mut stand = Stand::unnumbered("old").started();
    let other = Picture {
        width: 1,
        height: 1,
        rgba: vec![9, 8, 7, 255],
    };
    stand.fake.copy_image(pixel());
    stand.fake.state().swap_on_take = Some(Box::new(move |state| state.image = Some(other)));
    stand.tick();

    assert_eq!(stand.offered(), [], "what was read is not what was hashed");

    stand.tick();
    assert_eq!(
        stand.offered().len(),
        1,
        "it is looked at again, and the one that is there is sent"
    );
}

#[test]
fn the_clipboard_before_a_received_one_is_sent_again_when_it_is_copied_again() {
    for mut stand in stands().map(Stand::started) {
        stand.fake.copy_text("x");
        stand.tick();
        assert_eq!(stand.texts(), ["x"]);

        stand
            .sink
            .put(
                "Laptop",
                ClipContent::Text("w".to_owned()),
                ClipOrigin::Synced,
                &Wanted::until_given_up(),
            )
            .expect("written");
        stand.tick();
        assert_eq!(stand.texts(), ["x"], "what was received is not sent");

        stand.fake.copy_text("x");
        stand.tick();
        assert_eq!(stand.texts(), ["x", "x"], "but what the user copies after it is");
    }
}

#[test]
fn what_was_copied_while_the_choice_of_devices_was_off_is_not_sent() {
    for mut stand in stands().map(Stand::started) {
        // Off and on again between two ticks: the devices were the same at both.
        stand.chosen.fetch_add(2, Ordering::SeqCst);
        stand.fake.copy_text("while it was off");
        stand.tick();
        assert_eq!(stand.offered(), []);

        stand.fake.copy_text("afterwards");
        stand.tick();
        assert_eq!(stand.texts(), ["afterwards"]);
    }
}

#[test]
fn a_text_that_is_too_large_to_read_is_neither_read_nor_asked_about() {
    let mut stand = Stand::unnumbered("old").started();
    let huge = "x".repeat(usize::try_from(TEXT_CAP).expect("a size") + 1);

    stand.fake.copy_text(&huge);
    let reads = stand.fake.state().reads;
    stand.tick();
    stand.tick();

    assert_eq!(stand.offered(), []);
    assert_eq!(stand.told.asked(), []);
    assert_eq!(
        stand.fake.state().reads,
        reads + 2,
        "looked at, and not taken by the library"
    );

    // What comes after it is sent.
    stand.fake.copy_text("small");
    stand.tick();
    assert_eq!(stand.texts(), ["small"]);
}

#[test]
fn a_picture_whose_png_is_over_the_limit_is_not_decoded_for_the_sync() {
    let mut stand = Stand::on(Fake::default()).started();
    stand.fake.state().png_over = true;

    stand.fake.copy_image(pixel());
    stand.tick();
    stand.tick();

    assert_eq!(stand.offered(), []);
    assert_eq!(
        stand.told.asked(),
        [],
        "asking needs the pixels, which would have to be decoded"
    );
    assert_eq!(stand.fake.state().decodes, 0);

    // A picture that is not over is still found.
    stand.fake.state().png_over = false;
    stand.fake.copy_image(Picture {
        width: 1,
        height: 1,
        rgba: vec![9, 9, 9, 255],
    });
    stand.tick();
    assert!(matches!(stand.offered().as_slice(), [ClipContent::Png(_)]));
}

type Encode = dyn Fn(&Picture) -> Result<Vec<u8>, Unencoded> + Send + Sync;

/// A watch on a clipboard thread of its own, as the app has it, that makes its PNGs with `encode` on a thread of its own.
struct Threaded {
    fake: Fake,
    sink: AppSink,
    hub: Arc<Devices>,
    /// Keeps the thread of the clipboard alive.
    _thread: Arc<ClipboardThread>,
}

fn threaded(encode: impl Fn(&Picture) -> Result<Vec<u8>, Unencoded> + Send + Sync + 'static) -> Threaded {
    let fake = Fake::numbered();
    fake.state().text = Some("old".to_owned());

    // A write that waits for the clipboard thread longer than this would be told it timed out.
    let clipboard = fake.clone();
    let thread = Arc::new(
        ClipboardThread::new(Arc::new(move || Ok(Box::new(clipboard.clone()) as Box<dyn Backend>)))
            .waiting(Duration::from_millis(400)),
    );
    let told = Arc::new(Told::default());
    let sink = AppSink::new(
        Arc::clone(&thread),
        Arc::new(|_, _| Err(std::io::ErrorKind::Other.into())),
        told.clone(),
        Arc::new(AtomicBool::new(false)),
    );

    let hub = Arc::new(Devices {
        targets: Mutex::new(Some(vec![LAPTOP.parse().expect("a node id")])),
        offered: Mutex::default(),
    });
    let pace = Pace {
        every: Duration::from_millis(5),
        ceiling: Duration::from_millis(50),
        picture_every: Duration::ZERO,
        big_text_every: Duration::ZERO,
    };
    let encode: Arc<Encode> = Arc::new(encode);
    let watch = Watch::new(hub.clone(), Arc::new(Asks::inline(told)), sink.echo())
        .paced(pace)
        .working(Work::new(
            |task| {
                std::thread::spawn(task);
            },
            move |picture| encode(picture),
        ));
    thread.watch(Box::new(watch));

    Threaded {
        fake,
        sink,
        hub,
        _thread: thread,
    }
}

impl Threaded {
    fn offered(&self) -> Vec<ClipContent> {
        self.hub.offered.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn watching(&self) {
        assert!(
            until(|| self.fake.state().probes > 1),
            "the watch looks at the clipboard"
        );
    }
}

#[test]
fn a_slow_png_does_not_hold_up_what_a_device_sends() {
    let started = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&started);
    let rig = threaded(move |picture| {
        flag.store(true, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(1_200));

        encode_png(picture)
    });
    rig.watching();

    rig.fake.copy_image(pixel());
    assert!(until(|| started.load(Ordering::SeqCst)), "the picture is being encoded");

    // The write of a clipboard that came from a device finds the clipboard thread free (it waits 400 ms for it).
    let written = rig.sink.put(
        "Laptop",
        ClipContent::Text("from the laptop".to_owned()),
        ClipOrigin::Synced,
        &Wanted::until_given_up(),
    );
    assert!(written.is_ok(), "{written:?}");

    assert!(
        until(|| matches!(rig.offered().as_slice(), [ClipContent::Png(_)])),
        "and the picture is sent when it is done"
    );
}

#[test]
fn a_picture_that_the_clipboard_moved_on_from_while_it_was_encoded_is_dropped() {
    let (release, wait) = mpsc::channel::<()>();
    let wait = Mutex::new(wait);
    let rig = threaded(move |picture| {
        wait.lock().unwrap_or_else(PoisonError::into_inner).recv().ok();

        encode_png(picture)
    });
    rig.watching();

    rig.fake.copy_image(pixel());
    std::thread::sleep(Duration::from_millis(100));
    rig.fake.copy_text("typed meanwhile");
    assert!(until(|| matches!(rig.offered().as_slice(), [ClipContent::Text(_)])));

    release.send(()).expect("released");
    std::thread::sleep(Duration::from_millis(200));

    assert_eq!(rig.offered(), [ClipContent::Text("typed meanwhile".to_owned())]);
}
