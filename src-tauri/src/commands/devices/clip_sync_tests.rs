//! Tests of keeping the clipboards of two computers in step, each with a clipboard of its own (a fake), its sink, its watch
//! and its questions, over the real link: the app's and the peer's, paired in this process (see `fixtures.rs`).

use std::io::Cursor;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use pairpane_core::model::{ClipKind, ClipSent, IpcErrorCode};
use pairpane_core::view::thumb::Picture;
use pairpane_link::Link;
use tauri::async_runtime::block_on;

use super::clip_accept::{accepts, set_accepts};
use super::clip_sync::{set_syncs, syncs};
use super::convert_tests::NODE_ID;
use super::fixtures::Rig;
use crate::clipboard::Syncer;
use crate::clipboard::ask::Asks;
use crate::clipboard::echo;
use crate::clipboard::fake::{Fake, Told, Written, until};
use crate::clipboard::outbox::Delays;
use crate::clipboard::sink::{AppSink, Decode};
use crate::clipboard::thread::ClipboardThread;
use crate::clipboard::watch::{MAX_TEXT, Pace};
use crate::commands::clip::sync::large;
use crate::error::{CommandError, CommandResult};

/// One computer's clipboard: what it holds, what its user was told, and what keeps it in step.
struct Machine {
    fake: Fake,
    told: Arc<Told>,
    thread: Arc<ClipboardThread>,
    syncer: Syncer,
}

/// Decodes the PNG of a picture in the test (the app has a helper process for it, which a test has no executable for).
fn png_decoder() -> Decode {
    Arc::new(|bytes, _cancel| {
        let mut reader = png::Decoder::new(Cursor::new(bytes))
            .read_info()
            .map_err(|_| std::io::ErrorKind::InvalidData)?;
        let mut rgba = vec![0; reader.output_buffer_size().ok_or(std::io::ErrorKind::InvalidData)?];
        let info = reader
            .next_frame(&mut rgba)
            .map_err(|_| std::io::ErrorKind::InvalidData)?;
        rgba.truncate(info.buffer_size());

        Ok(Picture {
            width: info.width,
            height: info.height,
            rgba,
        })
    })
}

impl Machine {
    /// A computer whose clipboard has a change number, receiving through `link`'s sink.
    fn on(link: &Arc<Link>) -> Self {
        Self::looking_every(link, Duration::from_millis(20))
    }

    /// The same, whose watch looks every `every`.
    fn looking_every(link: &Arc<Link>, every: Duration) -> Self {
        let fake = Fake::numbered();
        let thread = fake.thread();
        let told = Arc::new(Told::default());
        let sink = Arc::new(AppSink::new(
            Arc::clone(&thread),
            png_decoder(),
            told.clone(),
            Arc::new(AtomicBool::new(false)),
        ));
        link.set_clip_sink(sink.clone()).expect("a sink");
        let pace = Pace {
            every,
            ceiling: Duration::from_millis(100),
            picture_every: Duration::ZERO,
            big_text_every: Duration::ZERO,
        };
        let syncer = Syncer::new(Arc::clone(&thread), sink.echo(), Arc::new(Asks::inline(told.clone())))
            .paced(pace, Delays::default());

        Self {
            fake,
            told,
            thread,
            syncer,
        }
    }

    /// Waits until the watch has looked at the clipboard (what is on it is remembered then, and not sent).
    fn watching(&self) {
        assert!(
            until(|| self.fake.state().probes > 0),
            "the watch looks at the clipboard"
        );
    }
}

/// The answer of `clip_sync_large` for the question `id` asked on `rig`'s app, with the clipboard of `app`.
fn answered(rig: &Rig, app: &Machine, id: u64, send: bool) -> CommandResult<Option<ClipSent>> {
    block_on(large(
        rig.app.clone(),
        Arc::clone(&app.thread),
        app.syncer.asks(),
        id,
        send,
    ))
}

/// What the page is told of a refusal.
fn said(error: &CommandError) -> String {
    serde_json::to_value(error).expect("json")["message"]
        .as_str()
        .expect("a text")
        .to_owned()
}

/// Time for what should not happen to have happened.
fn settle() {
    std::thread::sleep(Duration::from_millis(400));
}

/// Two computers that each keep their clipboards in step with the other (and nothing watches yet).
fn agreed() -> (Rig, Machine, Machine) {
    let rig = Rig::new();
    let (app, peer) = (Machine::on(&rig.app), Machine::on(&rig.peer));
    rig.app.set_clip_sync(&rig.peer_id(), true).expect("on here");
    rig.peer.set_clip_sync(&rig.app_id(), true).expect("on there");

    (rig, app, peer)
}

/// The same, both watching.
fn in_step() -> (Rig, Machine, Machine) {
    let (rig, app, peer) = agreed();
    app.syncer.start(&rig.app);
    peer.syncer.start(&rig.peer);
    app.watching();
    peer.watching();

    (rig, app, peer)
}

#[test]
fn two_apps_keep_clipboards_in_step() {
    let (_rig, app, peer) = in_step();

    app.fake.copy_text("from the desk");
    assert!(
        until(|| peer.fake.state().text.as_deref() == Some("from the desk")),
        "A to B"
    );

    peer.fake.copy_text("from the laptop");
    assert!(
        until(|| app.fake.state().text.as_deref() == Some("from the laptop")),
        "B to A"
    );

    // Formatted text and a picture follow.
    {
        let mut state = app.fake.state();
        state.text = Some("plain".to_owned());
        state.html = Some("<b>plain</b>".to_owned());
        state.token = state.token.map(|token| token + 1);
    }
    assert!(until(|| peer
        .fake
        .written()
        .iter()
        .any(|written| matches!(written, Written::Html { .. }))));
    let pixels = Picture {
        width: 2,
        height: 1,
        rgba: vec![1, 2, 3, 255, 4, 5, 6, 255],
    };
    app.fake.copy_image(pixels.clone());
    assert!(until(|| peer.fake.state().image.as_ref() == Some(&pixels)), "a picture");

    // Nothing bounces: each clipboard was written once for what the other copied, nobody was told of any, and the
    // user's copies were the only ones sent.
    settle();
    assert_eq!(peer.fake.written().len(), 3);
    assert_eq!(app.fake.written().len(), 1);
    assert_eq!((app.told.all(), peer.told.all()), (vec![], vec![]));
}

#[test]
fn what_is_marked_as_a_secret_is_not_sent_by_itself() {
    let (_rig, app, peer) = in_step();
    app.fake.state().concealment = crate::clipboard::backend::Concealment::Concealed;

    app.fake.copy_text("hunter2");
    settle();

    assert_eq!(peer.fake.written(), []);
}

#[test]
fn one_sided_sync_does_nothing() {
    let rig = Rig::new();
    let (app, peer) = (Machine::on(&rig.app), Machine::on(&rig.peer));
    // Only this side keeps in step: the other one does not take a clipboard that comes by itself.
    rig.app.set_clip_sync(&rig.peer_id(), true).expect("on here");
    app.syncer.start(&rig.app);
    app.watching();

    app.fake.copy_text("for nobody");
    settle();
    assert_eq!(peer.fake.written(), []);

    // Nor is the other side's accepted when it is not kept in step here.
    rig.peer.set_clip_sync(&rig.app_id(), true).expect("on there");
    rig.app.set_clip_sync(&rig.peer_id(), false).expect("off here");
    peer.syncer.start(&rig.peer);
    peer.watching();
    peer.fake.copy_text("also for nobody");
    settle();
    assert_eq!(app.fake.written(), []);
}

#[test]
fn large_item_confirm_sends() {
    let (rig, app, peer) = in_step();
    let big = "x".repeat(usize::try_from(MAX_TEXT).expect("a size") + 1);

    app.fake.copy_text(&big);
    assert!(until(|| !app.told.asked().is_empty()), "the user is asked");
    settle();
    assert_eq!(peer.fake.written(), [], "and nothing is sent before they answer");
    let question = app.told.asked().remove(0);
    assert_eq!(
        (question.content, question.bytes, question.devices),
        (ClipKind::Text, MAX_TEXT + 1, vec!["Laptop".to_owned()])
    );

    let sent = answered(&rig, &app, question.id, true).expect("answered");

    assert_eq!(
        sent,
        Some(ClipSent {
            content: ClipKind::Text
        })
    );
    assert!(until(|| peer.fake.state().text.as_deref() == Some(big.as_str())));
    // The question is over: answering it again is refused.
    let again = answered(&rig, &app, question.id, true).expect_err("refused");
    assert_eq!(again.code(), IpcErrorCode::NotFound);
}

#[test]
fn declining_a_large_item_sends_nothing() {
    let (rig, app, peer) = in_step();
    app.fake
        .copy_text(&"x".repeat(usize::try_from(MAX_TEXT).expect("a size") + 1));
    assert!(until(|| !app.told.asked().is_empty()));

    let answer = answered(&rig, &app, app.told.asked()[0].id, false).expect("answered");

    assert_eq!(answer, None);
    settle();
    assert_eq!(peer.fake.written(), []);
}

#[test]
fn confirm_after_change_refused() {
    let (rig, app, peer) = agreed();
    // A question that was asked about another clipboard than the one that is there now (no watch ran in between).
    app.syncer.asks().ask(
        echo::text("what was there"),
        ClipKind::Text,
        MAX_TEXT + 1,
        vec!["Laptop".to_owned()],
        || true,
    );
    app.fake.copy_text("something else");

    let refused = answered(&rig, &app, app.told.asked()[0].id, true).expect_err("refused");

    assert_eq!(said(&refused), "The clipboard has changed.");
    settle();
    assert_eq!(peer.fake.written(), []);
}

#[test]
fn confirm_refuses_a_clipboard_that_is_marked_now() {
    let rig = Rig::new();
    let app = Machine::on(&rig.app);
    rig.app.set_clip_sync(&rig.peer_id(), true).expect("on here");
    app.fake.copy_text("the same text");
    app.syncer.asks().ask(
        echo::text("the same text"),
        ClipKind::Text,
        MAX_TEXT + 1,
        vec!["Laptop".to_owned()],
        || true,
    );
    app.fake.state().concealment = crate::clipboard::backend::Concealment::Concealed;

    let refused = answered(&rig, &app, app.told.asked()[0].id, true).expect_err("refused");

    assert_eq!(said(&refused), "The clipboard has changed.");
}

#[test]
fn devices_clip_sync_get_set_and_unknown_device() {
    let rig = Rig::new();
    let app = Machine::on(&rig.app);
    let node = rig.peer_id();

    assert!(
        !block_on(syncs(rig.app.clone(), node)).expect("answered"),
        "off until the user turns it on"
    );

    block_on(set_syncs(rig.app.clone(), app.syncer.clone(), node, true)).expect("turned on");
    assert!(block_on(syncs(rig.app.clone(), node)).expect("answered"));
    assert!(
        block_on(accepts(rig.app.clone(), node)).expect("answered"),
        "and it takes its clipboard as well"
    );

    // Accepting turned off turns it off.
    block_on(set_accepts(rig.app.clone(), node, false)).expect("turned off");
    assert!(!block_on(syncs(rig.app.clone(), node)).expect("answered"));

    let stranger = NODE_ID.parse().expect("a node id");
    let read = block_on(syncs(rig.app.clone(), stranger)).expect_err("refused");
    let change = block_on(set_syncs(rig.app.clone(), app.syncer.clone(), stranger, true)).expect_err("refused");
    assert_eq!(
        (read.code(), change.code()),
        (IpcErrorCode::NotFound, IpcErrorCode::NotFound)
    );
}

#[test]
fn turning_sync_on_starts_the_watch_and_turning_it_off_stops_it() {
    let rig = Rig::new();
    let app = Machine::on(&rig.app);
    let node = rig.peer_id();
    settle();
    assert_eq!(
        app.fake.state().probes,
        0,
        "nothing looks at the clipboard while no device is kept in step with"
    );

    block_on(set_syncs(rig.app.clone(), app.syncer.clone(), node, true)).expect("turned on");
    app.watching();

    block_on(set_syncs(rig.app.clone(), app.syncer.clone(), node, false)).expect("turned off");
    settle();
    let probes = app.fake.state().probes;
    settle();
    assert_eq!(app.fake.state().probes, probes, "it stopped looking");

    // Turned on again, it starts again, and only remembers what is there.
    app.fake.copy_text("copied meanwhile");
    block_on(set_syncs(rig.app.clone(), app.syncer.clone(), node, true)).expect("turned on");
    assert!(until(|| app.fake.state().probes > probes));
}

#[test]
fn what_is_copied_while_sync_was_off_is_not_sent_when_it_is_turned_on_again_before_the_next_look() {
    let rig = Rig::new();
    let (app, peer) = (
        Machine::looking_every(&rig.app, Duration::from_millis(800)),
        Machine::on(&rig.peer),
    );
    let node = rig.peer_id();
    rig.app.set_clip_sync(&node, true).expect("on here");
    rig.peer.set_clip_sync(&rig.app_id(), true).expect("on there");
    app.syncer.start(&rig.app);
    app.watching();

    // Off, a copy, and on again, all between two looks of the watch (it never sees the devices change).
    block_on(set_syncs(rig.app.clone(), app.syncer.clone(), node, false)).expect("turned off");
    app.fake.copy_text("while it was off");
    block_on(set_syncs(rig.app.clone(), app.syncer.clone(), node, true)).expect("turned on");
    std::thread::sleep(Duration::from_millis(1_800));
    assert_eq!(peer.fake.written(), [], "it was copied before sync was on");

    app.fake.copy_text("afterwards");
    assert!(
        until(|| peer.fake.state().text.as_deref() == Some("afterwards")),
        "what is copied afterwards is sent"
    );
}
