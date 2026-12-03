//! A device that speaks the clipboard protocol by hand and wrongly, or too slowly: what is taken of it, and what is left
//! of the slots.

use std::sync::atomic::Ordering;
use std::time::Duration;

use iroh::endpoint::{Connection, RecvStream, SendStream};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use tokio::time::timeout;

use super::clip_tests::Rig;
use super::files_upload_tests::wait_until;
use super::tests::{Node, closed_with};
use crate::clip::{CLIP_ALPN, ClipContent, MAX_PNG_BYTES, MAX_TEXT_BYTES};
use crate::error::Error;
use crate::wire::{CLOSE_DONE, CLOSE_NOT_ALLOWED};

/// A frame of the files protocol, which the clipboard protocol speaks too.
fn frame(kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut whole = vec![kind];
    whole.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    whole.extend_from_slice(payload);

    whole
}

/// A stream of the clipboard protocol spoken by hand.
struct Raw {
    conn: Connection,
    send: SendStream,
    recv: RecvStream,
}

impl Raw {
    /// Connects `from` to `to` and sends `offer`, whatever it is.
    async fn open(from: &Node, to: &Node, offer: Value) -> Self {
        Self::open_bytes(from, to, offer.to_string().as_bytes()).await
    }

    /// Connects `from` to `to` and sends the bytes `offer` as a frame of JSON, whatever they are.
    async fn open_bytes(from: &Node, to: &Node, offer: &[u8]) -> Self {
        let mut raw = Self::connect(from, to).await;
        raw.write(&frame(b'J', offer)).await;

        raw
    }

    /// Connects `from` to `to` and starts an offer that it never finishes: the receiver waits for the rest of it.
    async fn stalled(from: &Node, to: &Node) -> Self {
        let mut raw = Self::connect(from, to).await;
        raw.write(b"J").await;

        raw
    }

    /// Connects `from` to `to` and opens the stream, with nothing sent yet.
    async fn connect(from: &Node, to: &Node) -> Self {
        let ctx = &from.link.ctx;
        let conn = ctx
            .endpoint
            .connect(ctx.dial(to.id(), &to.target().addrs), CLIP_ALPN)
            .await
            .unwrap();
        let (send, recv) = conn.open_bi().await.unwrap();

        Self { conn, send, recv }
    }

    /// Offers `parts` of version 1 and reads what the receiver says.
    async fn offer(from: &Node, to: &Node, parts: Value) -> (Self, Option<Value>) {
        let mut raw = Self::open(from, to, json!({"v": 1, "parts": parts})).await;
        let answer = raw.said().await;

        (raw, answer)
    }

    /// Offers `parts`, which the receiver takes, and returns with the stream ready for the content.
    async fn taken(from: &Node, to: &Node, parts: Value) -> Self {
        let (raw, answer) = Self::offer(from, to, parts).await;
        assert_eq!(answer, Some(json!({"ok": true})));

        raw
    }

    async fn write(&mut self, bytes: &[u8]) {
        self.send.write_all(bytes).await.unwrap();
    }

    /// The next JSON message, or `None` when the stream ended or was reset.
    async fn said(&mut self) -> Option<Value> {
        let mut head = [0u8; 5];
        let reading = async {
            self.recv.read_exact(&mut head).await.ok()?;
            let mut body = vec![0u8; u32::from_be_bytes([head[1], head[2], head[3], head[4]]) as usize];
            self.recv.read_exact(&mut body).await.ok()?;

            serde_json::from_slice(&body).ok()
        };

        timeout(Duration::from_secs(10), reading)
            .await
            .expect("no answer in time")
    }
}

fn text(size: usize) -> Value {
    json!([{"kind": "text", "size": size}])
}

/// Waits until the receiver holds no clipboard of the sender.
async fn freed(rig: &Rig) {
    let node = rig.sender.id();

    wait_until("the slot of the sender was not freed", || {
        rig.receiver.link.ctx.clip.slots.held(&node) == 0
    })
    .await;
}

/// Two more devices, paired with the receiver of `rig`.
async fn two_more_devices(rig: &Rig) -> (Node, Node) {
    let second = Node::start("tablet").await;
    let third = Node::start("phone").await;
    rig.receiver.pair_with(&second).await;
    rig.receiver.pair_with(&third).await;

    (second, third)
}

/// What the receiver of `rig` answers to a text that `from` sends it.
async fn sent_by(from: &Node, rig: &Rig) -> Result<(), Error> {
    timeout(
        Duration::from_secs(20),
        from.link
            .send_clip(&rig.receiver.id(), &ClipContent::Text("x".to_owned())),
    )
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn offers_this_version_does_not_take_are_refused_with_the_reason() {
    let rig = Rig::new().await;
    let cases = [
        (text(MAX_TEXT_BYTES + 1), "tooLarge"),
        (json!([{"kind": "html", "size": MAX_TEXT_BYTES + 1}]), "tooLarge"),
        (
            json!([{"kind": "html", "size": 1}, {"kind": "text", "size": MAX_TEXT_BYTES + 1}]),
            "tooLarge",
        ),
        (json!([{"kind": "png", "size": MAX_PNG_BYTES + 1}]), "tooLarge"),
        (json!([]), "unsupported"),
        (text(0), "unsupported"),
        (json!([{"kind": "files", "size": 4}]), "unsupported"),
        (
            json!([{"kind": "text", "size": 1}, {"kind": "html", "size": 1}]),
            "unsupported",
        ),
    ];

    for (parts, why) in cases {
        let (_raw, answer) = Raw::offer(&rig.sender, &rig.receiver, parts.clone()).await;

        assert_eq!(answer, Some(json!({"refused": why})), "{parts}");
    }
    assert_eq!(rig.sink.taken(), vec![]);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_offer_of_another_version_is_unsupported() {
    let rig = Rig::new().await;
    let mut raw = Raw::open(&rig.sender, &rig.receiver, json!({"v": 2, "parts": text(1)})).await;

    assert_eq!(raw.said().await, Some(json!({"refused": "unsupported"})));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_offer_is_judged_by_its_size_before_by_who_sent_it() {
    let rig = Rig::new().await;
    rig.receiver.link.set_clip_accept(&rig.sender.id(), false).unwrap();

    let (raw, too_large) = Raw::offer(&rig.sender, &rig.receiver, text(MAX_TEXT_BYTES + 1)).await;
    // The first stream holds the slot of the device until it is closed.
    drop(raw);
    freed(&rig).await;
    let (_raw, not_accepted) = Raw::offer(&rig.sender, &rig.receiver, text(5)).await;

    assert_eq!(too_large, Some(json!({"refused": "tooLarge"})));
    assert_eq!(not_accepted, Some(json!({"refused": "notAccepted"})));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_receiver_with_no_sink_says_it_is_unavailable() {
    let receiver = Node::start("laptop").await;
    let sender = Node::start("desktop").await;
    receiver.pair_with(&sender).await;

    let (_raw, answer) = Raw::offer(&sender, &receiver, text(5)).await;

    assert_eq!(answer, Some(json!({"refused": "unavailable"})));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_offer_that_a_newer_version_could_have_made_is_unsupported() {
    let rig = Rig::new().await;

    for offer in [
        // A field this version does not have, at the object and in a part.
        json!({"v": 1, "parts": text(1), "extra": true}),
        json!({"v": 1, "parts": [{"kind": "text", "size": 1, "extra": 1}]}),
        // A higher version, whatever else it says.
        json!({"v": 2, "parts": "anything"}),
        json!({"v": 3}),
        json!({"v": 2, "parts": [{"kind": "text", "size": -3}]}),
    ] {
        let mut raw = Raw::open(&rig.sender, &rig.receiver, offer.clone()).await;

        assert_eq!(raw.said().await, Some(json!({"refused": "unsupported"})), "{offer}");
        drop(raw);
        freed(&rig).await;
    }
    assert_eq!(rig.sink.taken(), vec![]);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_offer_of_this_version_that_is_malformed_ends_the_stream_and_is_not_called_a_newer_one() {
    let rig = Rig::new().await;

    for offer in [
        json!({"v": 1, "parts": [{"kind": "text", "size": -3}]}),
        json!({"v": 1, "parts": [{"kind": "text", "size": "5"}]}),
        json!({"v": 1, "parts": "text"}),
        json!({"v": 1}),
        json!({"v": "1", "parts": text(1)}),
        json!({"parts": text(1)}),
        json!({}),
    ] {
        let mut raw = Raw::open(&rig.sender, &rig.receiver, offer.clone()).await;

        assert_eq!(raw.said().await, None, "{offer}");
        assert_eq!(closed_with(&raw.conn).await, CLOSE_DONE, "{offer}");
        freed(&rig).await;
    }
    assert_eq!(rig.sink.taken(), vec![]);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_offer_that_is_not_a_json_object_ends_the_stream() {
    let rig = Rig::new().await;

    for offer in [&b"\"a string\""[..], b"[1]", b"{ not json", &[0xff, 0xfe][..]] {
        let mut raw = Raw::open_bytes(&rig.sender, &rig.receiver, offer).await;

        assert_eq!(raw.said().await, None, "{offer:?}");
        assert_eq!(closed_with(&raw.conn).await, CLOSE_DONE);
        freed(&rig).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn more_bytes_than_were_offered_end_the_stream_and_nothing_is_applied() {
    let rig = Rig::new().await;

    // Too many bytes in one frame, an extra frame after the whole, and a frame that is not data.
    for extra in [
        vec![frame(b'D', b"abcdef")],
        vec![frame(b'D', b"abcde"), frame(b'D', b"x")],
        vec![frame(b'J', b"{}")],
    ] {
        let mut raw = Raw::taken(&rig.sender, &rig.receiver, text(5)).await;
        for piece in &extra {
            raw.write(piece).await;
        }
        let _ = raw.send.finish();

        assert_eq!(raw.said().await, None);
        freed(&rig).await;
    }
    assert_eq!(rig.sink.taken(), vec![]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stream_that_ends_before_the_whole_is_sent_applies_nothing() {
    let rig = Rig::new().await;
    let mut raw = Raw::taken(&rig.sender, &rig.receiver, text(10)).await;

    raw.write(&frame(b'D', b"abc")).await;
    let _ = raw.send.finish();

    assert_eq!(raw.said().await, None);
    freed(&rig).await;
    assert_eq!(rig.sink.taken(), vec![]);
}

#[tokio::test(flavor = "multi_thread")]
async fn text_that_is_not_utf8_is_not_applied() {
    let rig = Rig::new().await;
    let mut raw = Raw::taken(&rig.sender, &rig.receiver, text(2)).await;

    raw.write(&frame(b'D', &[0xff, 0xfe])).await;
    let _ = raw.send.finish();

    assert_eq!(raw.said().await, Some(json!({"failed": "badContent"})));
    assert_eq!(rig.sink.taken(), vec![]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sender_that_stalls_loses_its_slot_and_can_send_again() {
    let rig = Rig::new().await;
    rig.receiver.link.ctx.clip.hooks.frame_ms.store(300, Ordering::Relaxed);
    let mut raw = Raw::taken(&rig.sender, &rig.receiver, text(10)).await;
    raw.write(&frame(b'D', b"abc")).await;

    // Nothing more comes.
    freed(&rig).await;

    assert_eq!(raw.said().await, None);
    rig.send(&ClipContent::Text("again".to_owned())).await.unwrap();
    assert_eq!(rig.sink.taken().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sender_that_trickles_is_stopped_when_the_whole_takes_too_long() {
    let rig = Rig::new().await;
    rig.receiver.link.ctx.clip.hooks.total_ms.store(600, Ordering::Relaxed);
    let mut raw = Raw::taken(&rig.sender, &rig.receiver, text(100)).await;

    // A byte at a time, each well within the wait for a frame, never done.
    for _ in 0..20 {
        raw.send.write_all(&frame(b'D', b"x")).await.ok();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    freed(&rig).await;
    assert_eq!(rig.sink.taken(), vec![]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_that_is_sending_is_not_taken_twice_and_the_second_is_told_it_is_busy() {
    let rig = Rig::new().await;
    let _holding = Raw::taken(&rig.sender, &rig.receiver, text(10)).await;

    let sent = rig.send(&ClipContent::Text("x".to_owned())).await;

    assert!(matches!(sent, Err(Error::Busy)), "{sent:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn three_devices_at_once_are_too_many_for_two_slots() {
    let rig = Rig::new().await;
    let (second, third) = two_more_devices(&rig).await;
    let _first_hold = Raw::taken(&rig.sender, &rig.receiver, text(10)).await;
    let _second_hold = Raw::taken(&second, &rig.receiver, text(10)).await;

    let sent = sent_by(&third, &rig).await;

    assert!(matches!(sent, Err(Error::Busy)), "{sent:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn devices_that_are_turned_away_do_not_take_the_places_of_the_others() {
    let rig = Rig::new().await;
    let (second, third) = two_more_devices(&rig).await;
    rig.receiver.link.set_clip_accept(&rig.sender.id(), false).unwrap();
    rig.receiver.link.set_clip_accept(&second.id(), false).unwrap();
    // Both start an offer and never finish it, so the receiver waits for them (up to 10 seconds) as long as they like.
    let _first_raw = Raw::stalled(&rig.sender, &rig.receiver).await;
    let _second_raw = Raw::stalled(&second, &rig.receiver).await;
    wait_until("the receiver did not take both connections", || {
        let slots = &rig.receiver.link.ctx.clip.slots;

        slots.held(&rig.sender.id()) == 1 && slots.held(&second.id()) == 1
    })
    .await;

    let sent = sent_by(&third, &rig).await;

    sent.unwrap();
    assert_eq!(rig.sink.taken().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_that_is_not_paired_is_closed_out() {
    let rig = Rig::new().await;
    let stranger = Node::start("stranger").await;
    let ctx = &stranger.link.ctx;

    let conn = ctx
        .endpoint
        .connect(ctx.dial(rig.receiver.id(), &rig.receiver.target().addrs), CLIP_ALPN)
        .await
        .unwrap();

    assert_eq!(closed_with(&conn).await, CLOSE_NOT_ALLOWED);
}

#[tokio::test(flavor = "multi_thread")]
async fn unpairing_in_the_middle_of_a_transfer_closes_it_and_nothing_is_applied() {
    let rig = Rig::new().await;
    let mut raw = Raw::taken(&rig.sender, &rig.receiver, text(10)).await;
    raw.write(&frame(b'D', b"abc")).await;

    rig.receiver.link.unpair(&rig.sender.id()).unwrap();

    assert_eq!(closed_with(&raw.conn).await, CLOSE_NOT_ALLOWED);
    assert_eq!(rig.sink.taken(), vec![]);
    freed(&rig).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_turned_away_while_the_content_comes_is_not_applied() {
    let rig = Rig::new().await;
    let mut raw = Raw::taken(&rig.sender, &rig.receiver, text(2)).await;

    rig.receiver.link.set_clip_accept(&rig.sender.id(), false).unwrap();
    raw.write(&frame(b'D', b"hi")).await;
    let _ = raw.send.finish();

    assert_eq!(raw.said().await, Some(json!({"failed": "notAccepted"})));
    assert_eq!(rig.sink.taken(), vec![]);
}

/// Waits until the sink has ended as many calls as `calls`.
async fn sink_ended(rig: &Rig, calls: usize) {
    wait_until("the sink's call did not end", || {
        rig.sink.ended.load(Ordering::SeqCst) == calls
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sink_that_takes_too_long_is_told_to_have_failed_and_never_applies_it_after() {
    let rig = Rig::new().await;
    rig.receiver.link.ctx.clip.hooks.sink_ms.store(200, Ordering::Relaxed);
    *crate::link::ctx::lock(&rig.sink.delay) = Duration::from_millis(1200);
    let node = rig.sender.id();

    let slow = rig.send(&ClipContent::Text("slow".to_owned())).await;

    assert!(matches!(slow, Err(Error::ClipRejected)), "{slow:?}");
    // The call goes on and keeps what it holds until it ends: the device's place and one among all.
    assert_eq!(rig.receiver.link.ctx.clip.slots.held(&node), 1);
    assert_eq!(rig.receiver.link.ctx.clip.global.available_permits(), 1);
    let busy = rig.send(&ClipContent::Text("again".to_owned())).await;
    assert!(matches!(busy, Err(Error::Busy)), "{busy:?}");

    sink_ended(&rig, 1).await;
    // What it was given was not wanted any more when it asked, so it was not applied.
    assert_eq!(rig.sink.taken(), vec![]);
    freed(&rig).await;
    assert_eq!(rig.receiver.link.ctx.clip.global.available_permits(), 2);
    *crate::link::ctx::lock(&rig.sink.delay) = Duration::ZERO;
    rig.send(&ClipContent::Text("quick".to_owned())).await.unwrap();
    assert_eq!(rig.sink.taken().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn unpairing_while_the_sink_works_applies_nothing_and_holds_the_slot_until_it_ends() {
    let rig = Rig::new().await;
    *crate::link::ctx::lock(&rig.sink.delay) = Duration::from_millis(1000);
    let node = rig.sender.id();
    let clip = ClipContent::Text("x".to_owned());
    let send = rig.send(&clip);
    let unpair = async {
        wait_until("the sink was not called", || rig.sink.began.load(Ordering::SeqCst) == 1).await;
        rig.receiver.link.unpair(&node).unwrap();
    };

    let (sent, ()) = tokio::join!(send, unpair);

    assert!(sent.is_err(), "{sent:?}");
    assert_eq!(rig.receiver.link.ctx.clip.slots.held(&node), 1);
    sink_ended(&rig, 1).await;
    assert_eq!(rig.sink.taken(), vec![]);
    freed(&rig).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_turned_away_while_the_sink_works_is_told_so_and_nothing_is_applied() {
    let rig = Rig::new().await;
    *crate::link::ctx::lock(&rig.sink.delay) = Duration::from_millis(600);
    let node = rig.sender.id();
    let clip = ClipContent::Text("x".to_owned());
    let send = rig.send(&clip);
    let turn_away = async {
        wait_until("the sink was not called", || rig.sink.began.load(Ordering::SeqCst) == 1).await;
        rig.receiver.link.set_clip_accept(&node, false).unwrap();
    };

    let (sent, ()) = tokio::join!(send, turn_away);

    assert!(matches!(sent, Err(Error::ClipNotAccepted)), "{sent:?}");
    assert_eq!(rig.sink.taken(), vec![]);
}
