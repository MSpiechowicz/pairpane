//! Tests of what happens to a clipboard that a device sent: it becomes the clipboard of this computer, the user is told, and
//! a picture that does not decode changes nothing.

use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use pairpane_core::model::ClipKind;
use pairpane_core::view::thumb::{Picture, decode_png_full};
use pairpane_link::{ClipContent, ClipRefusal, ClipSink, Wanted};

use super::backend::Failure;
use super::fake::{Fake, Told, Written};
use super::sink::{AppSink, Decode};

/// A clipboard that is wanted until the test gives it up.
fn wanted() -> Wanted {
    Wanted::until_given_up()
}

fn picture() -> Picture {
    Picture {
        width: 2,
        height: 1,
        rgba: vec![1, 2, 3, 4, 5, 6, 7, 8],
    }
}

/// A decoder that answers with `picture`, or fails the way `error` says, in place of the helper process.
fn decoding(answer: Result<Picture, io::ErrorKind>) -> Decode {
    Arc::new(move |_bytes, _cancel| answer.clone().map_err(io::Error::from))
}

struct Rig {
    fake: Fake,
    told: Arc<Told>,
    sink: AppSink,
}

impl Rig {
    fn new(decode: Decode) -> Self {
        let fake = Fake::default();
        let told = Arc::new(Told::default());
        let sink = AppSink::new(fake.thread(), decode, told.clone(), Arc::new(AtomicBool::new(false)));

        Self { fake, told, sink }
    }
}

#[test]
fn a_text_becomes_the_clipboard_and_the_user_is_told_who_sent_it() {
    let rig = Rig::new(decoding(Err(io::ErrorKind::Other)));

    rig.sink
        .put("Laptop", ClipContent::Text("hello".to_owned()), &wanted())
        .expect("taken");

    assert_eq!(rig.fake.written(), [Written::Text("hello".to_owned())]);
    assert_eq!(rig.told.all(), [("Laptop".to_owned(), ClipKind::Text)]);
}

#[test]
fn formatted_text_becomes_the_clipboard_with_its_plain_text() {
    let rig = Rig::new(decoding(Err(io::ErrorKind::Other)));
    let clip = ClipContent::Html {
        html: "<b>hi</b>".to_owned(),
        alt: Some("hi".to_owned()),
    };

    rig.sink.put("Laptop", clip, &wanted()).expect("taken");

    assert_eq!(
        rig.fake.written(),
        [Written::Html {
            html: "<b>hi</b>".to_owned(),
            alt: Some("hi".to_owned())
        }]
    );
    assert_eq!(rig.told.all(), [("Laptop".to_owned(), ClipKind::RichText)]);
}

#[test]
fn a_picture_becomes_the_clipboard_as_what_the_decoder_made_of_its_bytes() {
    let rig = Rig::new(decoding(Ok(picture())));

    rig.sink
        .put("Laptop", ClipContent::Png(vec![0x89, b'P']), &wanted())
        .expect("taken");

    assert_eq!(rig.fake.written(), [Written::Image(picture())]);
    assert_eq!(rig.told.all(), [("Laptop".to_owned(), ClipKind::Image)]);
}

#[test]
fn a_picture_that_does_not_decode_is_bad_content_and_changes_nothing() {
    for kind in [
        io::ErrorKind::InvalidData,
        io::ErrorKind::InvalidInput,
        io::ErrorKind::Unsupported,
    ] {
        let rig = Rig::new(decoding(Err(kind)));
        rig.fake.state().text = Some("what was there".to_owned());

        let refused = rig.sink.put("Laptop", ClipContent::Png(vec![1, 2, 3]), &wanted());

        assert_eq!(refused, Err(ClipRefusal::BadContent), "{kind:?}");
        assert_eq!(rig.fake.written(), []);
        assert_eq!(rig.fake.state().text.as_deref(), Some("what was there"));
        assert_eq!(rig.told.all(), []);
    }
}

#[test]
fn a_decoder_that_could_not_run_is_a_clipboard_that_could_not_be_written() {
    let rig = Rig::new(decoding(Err(io::ErrorKind::NotFound)));

    assert_eq!(
        rig.sink.put("Laptop", ClipContent::Png(vec![1]), &wanted()),
        Err(ClipRefusal::Clipboard)
    );
}

#[test]
fn bytes_that_are_no_png_are_refused_by_the_real_decoder_without_a_helper() {
    let decode: Decode = Arc::new(|bytes, cancel| decode_png_full(bytes, cancel, Path::new("/nonexistent/helper")));
    let rig = Rig::new(decode);

    let refused = rig
        .sink
        .put("Laptop", ClipContent::Png(b"GIF89a not a png".to_vec()), &wanted());

    assert_eq!(refused, Err(ClipRefusal::BadContent));
    assert_eq!(rig.fake.written(), []);
}

#[test]
fn a_clipboard_that_cannot_be_written_is_refused_and_nobody_is_told() {
    let rig = Rig::new(decoding(Ok(picture())));
    rig.fake.state().broken = Some(Failure::Failed);

    let refused = rig.sink.put("Laptop", ClipContent::Text("x".to_owned()), &wanted());

    assert_eq!(refused, Err(ClipRefusal::Clipboard));
    assert_eq!(rig.told.all(), []);
}

#[test]
fn nothing_is_written_once_the_app_is_exiting() {
    let fake = Fake::default();
    let cancel = Arc::new(AtomicBool::new(true));
    let sink = AppSink::new(
        fake.thread(),
        decoding(Ok(picture())),
        Arc::new(Told::default()),
        cancel,
    );

    assert_eq!(
        sink.put("Laptop", ClipContent::Text("x".to_owned()), &wanted()),
        Err(ClipRefusal::Clipboard)
    );
    assert_eq!(fake.written(), []);
}

#[test]
fn two_clipboards_are_never_written_at_once() {
    let (inside, most) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let decode: Decode = {
        let (inside, most) = (Arc::clone(&inside), Arc::clone(&most));

        Arc::new(move |_bytes, _cancel| {
            let now = inside.fetch_add(1, Ordering::SeqCst) + 1;
            most.fetch_max(now, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(60));
            inside.fetch_sub(1, Ordering::SeqCst);

            Ok(picture())
        })
    };
    let rig = Arc::new(Rig::new(decode));

    let workers: Vec<_> = (0..3)
        .map(|_| {
            let rig = Arc::clone(&rig);

            std::thread::spawn(move || rig.sink.put("Laptop", ClipContent::Png(vec![1]), &wanted()))
        })
        .collect();
    for worker in workers {
        worker.join().expect("no panic").expect("taken");
    }

    assert_eq!(most.load(Ordering::SeqCst), 1);
    assert_eq!(rig.fake.written().len(), 3);
}

#[test]
fn a_clipboard_that_is_not_wanted_any_more_is_not_written() {
    let rig = Rig::new(decoding(Ok(picture())));
    let given_up = wanted();
    given_up.give_up();

    let refused = rig.sink.put("Laptop", ClipContent::Text("late".to_owned()), &given_up);

    assert_eq!(refused, Err(ClipRefusal::NotWanted));
    assert_eq!(rig.fake.written(), []);
    assert_eq!(rig.told.all(), []);
}

#[test]
fn a_picture_that_stopped_being_wanted_while_it_was_decoded_is_not_written() {
    let given_up = wanted();
    let decode: Decode = {
        let given_up = given_up.clone();

        Arc::new(move |_bytes, _cancel| {
            // The device is unpaired, or the link stopped waiting, while the helper works.
            given_up.give_up();

            Ok(picture())
        })
    };
    let rig = Rig::new(decode);

    let refused = rig.sink.put("Laptop", ClipContent::Png(vec![1]), &given_up);

    assert_eq!(refused, Err(ClipRefusal::NotWanted));
    assert_eq!(rig.fake.written(), []);
    assert_eq!(rig.told.all(), []);
}

#[test]
fn a_clipboard_that_stopped_being_wanted_while_it_waited_for_its_turn_is_not_written() {
    let rig = Arc::new(Rig::new(decoding(Ok(picture()))));
    let (waiting, other) = (wanted(), wanted());
    // The first clipboard holds the turn for a while (a slow write).
    rig.fake.state().slow = Duration::from_millis(300);
    let first = {
        let (rig, other) = (Arc::clone(&rig), other.clone());

        std::thread::spawn(move || rig.sink.put("Laptop", ClipContent::Text("first".to_owned()), &other))
    };
    std::thread::sleep(Duration::from_millis(100));
    let second = {
        let (rig, waiting) = (Arc::clone(&rig), waiting.clone());

        std::thread::spawn(move || {
            rig.sink
                .put("Desktop", ClipContent::Text("second".to_owned()), &waiting)
        })
    };
    std::thread::sleep(Duration::from_millis(50));

    waiting.give_up();

    assert_eq!(first.join().expect("no panic"), Ok(()));
    assert_eq!(second.join().expect("no panic"), Err(ClipRefusal::NotWanted));
    assert_eq!(rig.fake.written(), [Written::Text("first".to_owned())]);
    assert_eq!(rig.told.all(), [("Laptop".to_owned(), ClipKind::Text)]);
}

/// A clipboard that waits in the queue behind a slow write (of "slow") until `stop` ends the wish for it, which is the
/// call's `Wanted` and the flag of the app exiting. What the call answered, and what was written at the end.
fn queued_until(stop: impl FnOnce(&Wanted, &AtomicBool)) -> (Result<(), ClipRefusal>, Vec<Written>) {
    let fake = Fake::default();
    fake.state().slow = Duration::from_millis(300);
    let thread = fake.thread();
    let cancel = Arc::new(AtomicBool::new(false));
    let sink = AppSink::new(
        Arc::clone(&thread),
        decoding(Ok(picture())),
        Arc::new(Told::default()),
        Arc::clone(&cancel),
    );
    let slow = {
        let thread = Arc::clone(&thread);

        std::thread::spawn(move || thread.run(|clipboard| clipboard.set_text("slow")))
    };
    std::thread::sleep(Duration::from_millis(100));
    let asked = wanted();
    let queued = {
        let asked = asked.clone();

        std::thread::spawn(move || sink.put("Laptop", ClipContent::Text("queued".to_owned()), &asked))
    };
    std::thread::sleep(Duration::from_millis(50));

    stop(&asked, &cancel);

    assert_eq!(slow.join().expect("no panic"), Ok(()));

    (queued.join().expect("no panic"), fake.written())
}

#[test]
fn a_clipboard_given_up_while_it_is_queued_behind_a_slow_write_is_not_written() {
    let (answer, written) = queued_until(|asked, _cancel| asked.give_up());

    assert_eq!(answer, Err(ClipRefusal::NotWanted));
    assert_eq!(written, [Written::Text("slow".to_owned())]);
}

#[test]
fn a_clipboard_that_waits_for_its_turn_while_the_app_exits_is_not_written() {
    let (answer, written) = queued_until(|_asked, cancel| cancel.store(true, Ordering::Release));

    assert_eq!(answer, Err(ClipRefusal::NotWanted));
    assert_eq!(written, [Written::Text("slow".to_owned())]);
}
