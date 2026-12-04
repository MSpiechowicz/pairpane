//! Tests of `clip_send` and of receiving: the app's real link towards a device paired with it (see
//! `devices/fixtures.rs`), with a fake clipboard on this side and a recording sink on the device's.

use std::io::Cursor;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use pairpane_core::model::{ClipKind, ClipSendOutcome, IpcErrorCode};
use pairpane_core::view::thumb::Picture;
use pairpane_link::{ClipContent, ClipOrigin, ClipRefusal, ClipSink, Error, Wanted};
use tauri::async_runtime::block_on;

use super::{manual_failure, send, send_by_marks, send_failure};
use crate::clipboard::backend::{Backend, Concealment, Failure};
use crate::clipboard::fake::{Fake, Told, Written};
use crate::clipboard::sink::AppSink;
use crate::clipboard::thread::ClipboardThread;
use crate::commands::devices::fixtures::{PEER_NAME, Rig};
use crate::commands::ops::Ops;
use crate::error::{CommandError, CommandResult};

/// The sink of the device that is sent to: what it is given, by whom, and how it was sent.
#[derive(Default)]
struct Recorder(Mutex<Vec<(String, ClipContent, ClipOrigin)>>);

impl ClipSink for Recorder {
    fn put(&self, from_name: &str, clip: ClipContent, origin: ClipOrigin, _wanted: &Wanted) -> Result<(), ClipRefusal> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((from_name.to_owned(), clip, origin));

        Ok(())
    }
}

impl Recorder {
    fn taken(&self) -> Vec<(String, ClipContent)> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|(name, clip, _)| (name.clone(), clip.clone()))
            .collect()
    }

    /// How each clipboard was sent.
    fn origins(&self) -> Vec<ClipOrigin> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|(_, _, origin)| *origin)
            .collect()
    }
}

/// A rig whose peer takes what it is sent.
fn receiving() -> (Rig, Arc<Recorder>) {
    let rig = Rig::new();
    let recorder = Arc::new(Recorder::default());
    rig.peer.set_clip_sink(recorder.clone()).expect("a sink");

    (rig, recorder)
}

fn sent(rig: &Rig, clipboard: &Fake) -> CommandResult<ClipSendOutcome> {
    sent_by(rig, clipboard.thread())
}

/// `send` with the clipboard of `thread`, and the transfers of a fresh engine (nothing here is a file).
fn sent_by(rig: &Rig, thread: Arc<ClipboardThread>) -> CommandResult<ClipSendOutcome> {
    block_on(send(
        rig.app.clone(),
        thread,
        rig.peer_id(),
        &Ops::default(),
        &rig.remotes,
    ))
}

fn said(error: &CommandError) -> String {
    serde_json::to_value(error).expect("json")["message"]
        .as_str()
        .expect("a text")
        .to_owned()
}

#[test]
fn a_text_is_sent_and_the_device_is_given_it_with_the_name_of_this_computer() {
    let (rig, recorder) = receiving();

    let answer = sent(&rig, &Fake::holding_text("hello")).expect("sent");

    assert_eq!(
        answer,
        ClipSendOutcome::Sent {
            content: ClipKind::Text
        }
    );
    assert_eq!(
        recorder.taken(),
        [("Desk".to_owned(), ClipContent::Text("hello".to_owned()))]
    );
}

#[test]
fn a_clipboard_is_sent_as_a_secret_when_it_is_marked_or_not_known_not_to_be() {
    for (concealment, concealed) in [
        (Concealment::Plain, false),
        (Concealment::Concealed, true),
        (Concealment::Unknown, true),
    ] {
        let (rig, recorder) = receiving();
        let clipboard = Fake::holding_text("hunter2");
        clipboard.state().concealment = concealment;

        sent(&rig, &clipboard).expect("sent");

        assert_eq!(recorder.origins(), [ClipOrigin::Sent { concealed }], "{concealment:?}");
    }
}

/// How a device that cannot take a secret (a Pairpane from before it) is sent a clipboard: which kinds of send were made.
fn sent_to_an_old_device(marks: Concealment, then: Result<(), Error>) -> (Vec<&'static str>, Result<(), Error>) {
    let calls = Mutex::new(Vec::new());
    let note = |call: &'static str| calls.lock().unwrap_or_else(PoisonError::into_inner).push(call);

    let result = block_on(send_by_marks(
        marks,
        || async {
            note("secret");

            Err(Error::NeedsUpdate)
        },
        || async {
            note("ordinary");

            then
        },
    ));
    let calls = calls.into_inner().unwrap_or_else(PoisonError::into_inner);

    (calls, result)
}

#[test]
fn a_secret_for_a_device_that_cannot_take_one_is_not_sent_as_an_ordinary_clipboard() {
    let (calls, result) = sent_to_an_old_device(Concealment::Concealed, Ok(()));

    assert_eq!(calls, ["secret"]);
    assert!(matches!(result, Err(Error::NeedsUpdate)), "{result:?}");
    assert_eq!(
        said(&manual_failure(&Error::NeedsUpdate, Concealment::Concealed, PEER_NAME)),
        "Update Pairpane on Laptop to send it a password."
    );
}

#[test]
fn marks_that_were_not_known_do_not_make_the_user_update_a_device_that_cannot_take_a_secret() {
    let (calls, result) = sent_to_an_old_device(Concealment::Unknown, Ok(()));

    assert_eq!(
        calls,
        ["secret", "ordinary"],
        "tried as a secret, then once as an ordinary one"
    );
    assert!(result.is_ok(), "{result:?}");

    // Another failure of the first try is not retried, and a failure of the retry is told as it is.
    let (calls, result) = sent_to_an_old_device(Concealment::Unknown, Err(Error::ClipNotAccepted));
    assert_eq!(calls, ["secret", "ordinary"]);
    assert_eq!(
        said(&manual_failure(
            &result.expect_err("refused"),
            Concealment::Unknown,
            PEER_NAME
        )),
        "Laptop doesn't accept clipboard from this computer."
    );
    assert_eq!(
        said(&manual_failure(&Error::NeedsUpdate, Concealment::Unknown, PEER_NAME)),
        "Update Pairpane on Laptop to send it the clipboard."
    );
}

#[test]
fn an_ordinary_clipboard_is_sent_as_one_and_only_once() {
    let (calls, result) = sent_to_an_old_device(Concealment::Plain, Ok(()));

    assert_eq!(calls, ["ordinary"]);
    assert!(result.is_ok());
}

#[test]
fn formatted_text_is_sent_with_its_plain_text_beside_it() {
    let (rig, recorder) = receiving();
    let clipboard = Fake::holding_text("hi");
    clipboard.state().html = Some("<b>hi</b>".to_owned());

    let answer = sent(&rig, &clipboard).expect("sent");

    assert_eq!(
        answer,
        ClipSendOutcome::Sent {
            content: ClipKind::RichText
        }
    );
    assert_eq!(
        recorder.taken(),
        [(
            "Desk".to_owned(),
            ClipContent::Html {
                html: "<b>hi</b>".to_owned(),
                alt: Some("hi".to_owned())
            }
        )]
    );
}

#[test]
fn a_picture_is_sent_as_a_png_of_the_same_pixels() {
    let (rig, recorder) = receiving();
    let clipboard = Fake::default();
    let pixels = vec![9, 8, 7, 255, 1, 2, 3, 128];
    clipboard.state().image = Some(Picture {
        width: 2,
        height: 1,
        rgba: pixels.clone(),
    });

    let answer = sent(&rig, &clipboard).expect("sent");

    assert_eq!(
        answer,
        ClipSendOutcome::Sent {
            content: ClipKind::Image
        }
    );
    let taken = recorder.taken();
    let [(_, ClipContent::Png(png))] = taken.as_slice() else {
        panic!("a picture is sent as a PNG");
    };
    let mut reader = png::Decoder::new(Cursor::new(png.as_slice()))
        .read_info()
        .expect("a PNG");
    let mut decoded = vec![0; reader.output_buffer_size().expect("a size")];
    let info = reader.next_frame(&mut decoded).expect("a frame");
    assert_eq!((info.width, info.height), (2, 1));
    assert_eq!(&decoded[..8], pixels.as_slice());
}

#[test]
fn a_picture_that_is_slow_to_read_is_waited_for_longer_than_a_simple_call_is() {
    let (rig, recorder) = receiving();
    let clipboard = Fake::default();
    {
        let mut state = clipboard.state();
        state.image = Some(Picture {
            width: 1,
            height: 1,
            rgba: vec![1, 2, 3, 255],
        });
        // Looking for text and then reading the picture takes more than a simple call is waited for (here 100 ms).
        state.slow_read = Duration::from_millis(150);
    }
    let source = clipboard.clone();
    let thread = Arc::new(
        ClipboardThread::new(Arc::new(move || Ok(Box::new(source.clone()) as Box<dyn Backend>)))
            .waiting(Duration::from_millis(100))
            .reading(Duration::from_secs(10)),
    );

    let answer = sent_by(&rig, thread).expect("sent");

    assert_eq!(
        answer,
        ClipSendOutcome::Sent {
            content: ClipKind::Image
        }
    );
    assert_eq!(recorder.taken().len(), 1);
}

#[test]
fn an_empty_clipboard_is_told_so() {
    let (rig, recorder) = receiving();

    let refused = sent(&rig, &Fake::default()).expect_err("refused");

    assert_eq!(said(&refused), "The clipboard is empty.");
    assert_eq!(recorder.taken(), []);
}

#[test]
fn a_clipboard_that_cannot_be_read_is_told_so() {
    let (rig, _recorder) = receiving();
    let clipboard = Fake::holding_text("x");
    clipboard.state().broken = Some(Failure::Failed);

    let refused = sent(&rig, &clipboard).expect_err("refused");

    assert_eq!(said(&refused), "The clipboard could not be read.");
    assert_eq!(refused.code(), IpcErrorCode::Io);
}

#[test]
fn a_clipboard_that_is_busy_with_other_work_is_told_to_be_tried_again() {
    let (rig, recorder) = receiving();
    let clipboard = Fake::holding_text("x");
    clipboard.state().slow = Duration::from_millis(800);
    let thread = clipboard.thread();
    // One write runs on the clipboard thread and another waits behind it: there is no room for a read.
    let writers: Vec<_> = ["one", "two"]
        .into_iter()
        .map(|text| {
            let thread = Arc::clone(&thread);
            let writer = std::thread::spawn(move || thread.run(move |clipboard| clipboard.set_text(text, false)));
            std::thread::sleep(Duration::from_millis(100));

            writer
        })
        .collect();

    let refused = sent_by(&rig, Arc::clone(&thread)).expect_err("refused");

    assert_eq!(said(&refused), "The clipboard is busy. Try again.");
    assert_eq!(refused.code(), IpcErrorCode::Busy);
    assert_eq!(recorder.taken(), []);
    for writer in writers {
        writer.join().expect("no panic").expect("written");
    }
}

#[test]
fn a_device_that_is_not_paired_is_not_found_before_the_clipboard_is_read() {
    let (rig, recorder) = receiving();
    let clipboard = Fake::holding_text("x");
    clipboard.state().broken = Some(Failure::Failed);
    let stranger = "5866666666666666666666666666666666666666666666666666666666666666";

    let refused = block_on(send(
        rig.app.clone(),
        clipboard.thread(),
        stranger.parse().expect("a node id"),
        &Ops::default(),
        &rig.remotes,
    ))
    .expect_err("refused");

    assert_eq!(refused.code(), IpcErrorCode::NotFound);
    assert_eq!(recorder.taken(), []);
}

#[test]
fn a_device_that_turned_this_computer_off_is_named_in_the_refusal() {
    let (rig, recorder) = receiving();
    rig.peer.set_clip_accept(&rig.app_id(), false).expect("turned off");

    let refused = sent(&rig, &Fake::holding_text("x")).expect_err("refused");

    assert_eq!(said(&refused), "Laptop doesn't accept clipboard from this computer.");
    assert_eq!(refused.code(), IpcErrorCode::Forbidden);
    assert_eq!(recorder.taken(), []);
}

#[test]
fn a_device_that_has_nowhere_to_put_a_clipboard_is_named_in_the_refusal() {
    let rig = Rig::new();

    let refused = sent(&rig, &Fake::holding_text("x")).expect_err("refused");

    assert_eq!(said(&refused), "Laptop could not use that clipboard.");
}

#[test]
fn a_text_over_the_limit_is_refused_as_too_large_without_asking_the_device() {
    let (rig, recorder) = receiving();

    let refused = sent(&rig, &Fake::holding_text(&"x".repeat(16 * 1024 * 1024 + 1))).expect_err("refused");

    assert!(
        said(&refused).starts_with("The clipboard is too large to send."),
        "{}",
        said(&refused)
    );
    assert_eq!(recorder.taken(), []);
}

#[test]
fn what_the_other_device_answers_is_told_in_words_that_name_it() {
    let table = [
        (
            Error::ClipNotAccepted,
            "Laptop doesn't accept clipboard from this computer.",
        ),
        (
            Error::NeedsUpdate,
            "Update Pairpane on Laptop to send it the clipboard.",
        ),
        (Error::Busy, "Laptop is still receiving a clipboard. Try again."),
        (
            Error::NotPairedThere,
            "Laptop does not have this computer paired. Pair them again.",
        ),
        (Error::ClipRejected, "Laptop could not use that clipboard."),
        (Error::PairingTimedOut, "Laptop did not answer in time."),
        (
            Error::Unreachable("10.0.0.5:47620".to_owned()),
            "Laptop could not be reached.",
        ),
    ];

    for (error, text) in table {
        assert_eq!(said(&send_failure(&error, PEER_NAME)), text, "{error:?}");
    }
}

#[test]
fn the_codes_the_page_acts_on_follow_what_went_wrong() {
    let table = [
        (Error::ClipNotAccepted, IpcErrorCode::Forbidden),
        (Error::NeedsUpdate, IpcErrorCode::Unsupported),
        (Error::Busy, IpcErrorCode::Busy),
        (Error::PairingTimedOut, IpcErrorCode::Timeout),
        (Error::Unreachable(String::new()), IpcErrorCode::Io),
        (Error::ClipTooLarge, IpcErrorCode::InvalidInput),
        (Error::UnknownDevice, IpcErrorCode::NotFound),
    ];

    for (error, code) in table {
        assert_eq!(send_failure(&error, PEER_NAME).code(), code, "{error:?}");
    }
}

#[test]
fn a_clipboard_that_the_device_sends_becomes_the_clipboard_here_and_the_user_is_told() {
    let rig = Rig::new();
    let clipboard = Fake::default();
    let told = Arc::new(Told::default());
    let decode = Arc::new(|_: Vec<u8>, _: &AtomicBool| Err(std::io::ErrorKind::Other.into()));
    rig.app
        .set_clip_sink(Arc::new(AppSink::new(
            clipboard.thread(),
            decode,
            told.clone(),
            Arc::new(AtomicBool::new(false)),
        )))
        .expect("a sink");

    block_on(
        rig.peer
            .send_clip(&rig.app_id(), &ClipContent::Text("from the laptop".to_owned())),
    )
    .expect("sent");

    assert_eq!(clipboard.written(), [Written::Text("from the laptop".to_owned())]);
    assert_eq!(told.all(), [(PEER_NAME.to_owned(), ClipKind::Text)]);
}

#[test]
fn a_device_that_is_turned_off_here_cannot_put_a_clipboard_on_it() {
    let rig = Rig::new();
    let clipboard = Fake::default();
    rig.app
        .set_clip_sink(Arc::new(AppSink::new(
            clipboard.thread(),
            Arc::new(|_: Vec<u8>, _: &AtomicBool| Err(std::io::ErrorKind::Other.into())),
            Arc::new(Told::default()),
            Arc::new(AtomicBool::new(false)),
        )))
        .expect("a sink");
    rig.app.set_clip_accept(&rig.peer_id(), false).expect("turned off");

    let refused = block_on(rig.peer.send_clip(&rig.app_id(), &ClipContent::Text("x".to_owned())));

    assert!(matches!(refused, Err(Error::ClipNotAccepted)), "{refused:?}");
    assert_eq!(clipboard.written(), []);
}
