//! An upload that loses its connection and goes on: what the device keeps, what it says on the wire, and the writer that
//! makes a new connection by itself.

use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use iroh::endpoint::{Connection, ReadExactError, RecvStream, SendStream, VarInt};
use pairpane_core::vfs::RemoteWriter;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use tokio::time::timeout;

use super::files_tests::{Rig, path};
use super::files_upload_tests::{content, names_in, wait_until};
use super::files_wire_tests::frame;
use super::files_write_tests::{end, with};
use super::tests::Node;
use crate::files::{DeviceSite, FILES_ALPN, Limits};
use crate::link::ctx::Ctx;

/// What the device said on a stream.
#[derive(Debug, PartialEq)]
pub(super) enum Said {
    Json(Value),
    End,
    Gone,
}

/// A stream of the files protocol spoken by hand, on a connection of its own.
pub(super) struct Raw {
    conn: Connection,
    send: SendStream,
    recv: RecvStream,
}

impl Raw {
    /// Sends `request` from `from` to `to` on a new connection.
    pub(super) async fn open(from: &Node, to: &Node, request: Value) -> Self {
        let ctx = &from.link.ctx;
        let conn = ctx
            .endpoint
            .connect(ctx.dial(to.id(), &to.target().addrs), FILES_ALPN)
            .await
            .unwrap();
        let (mut send, recv) = conn.open_bi().await.unwrap();
        send.write_all(&frame(b'J', request.to_string().as_bytes()))
            .await
            .unwrap();

        Self { conn, send, recv }
    }

    /// Asks the owner of `rig` to make `at` as an upload that can be taken up again: the stream, and the token.
    pub(super) async fn begin(rig: &Rig, at: &str) -> (Self, String) {
        let mut raw = Self::open(&rig.viewer, &rig.owner, json!({"op": "upload", "path": at})).await;
        let Said::Json(told) = raw.said().await else {
            panic!("no answer to the upload");
        };
        let token = told["uploading"]["token"].as_str().unwrap().to_owned();
        assert_eq!(token.len(), 32);
        assert!(token.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));

        (raw, token)
    }

    /// Asks to take the upload under `token` up again.
    pub(super) async fn resume(rig: &Rig, at: &str, token: &str) -> Self {
        Self::open(
            &rig.viewer,
            &rig.owner,
            json!({"op": "resume", "path": at, "token": token}),
        )
        .await
    }

    pub(super) async fn said(&mut self) -> Said {
        let mut head = [0u8; 5];
        let reading = async {
            match self.recv.read_exact(&mut head).await {
                Ok(()) => {}
                Err(ReadExactError::FinishedEarly(0)) => return Said::End,
                Err(_) => return Said::Gone,
            }

            let mut body = vec![0u8; u32::from_be_bytes([head[1], head[2], head[3], head[4]]) as usize];
            match self.recv.read_exact(&mut body).await {
                Ok(()) => Said::Json(serde_json::from_slice(&body).unwrap()),
                Err(_) => Said::Gone,
            }
        };

        timeout(Duration::from_secs(10), reading).await.unwrap()
    }

    /// Sends `bytes` in frames of the most a frame holds.
    pub(super) async fn data(&mut self, bytes: &[u8]) {
        for piece in bytes.chunks(262_144) {
            self.send.write_all(&frame(b'D', piece)).await.unwrap();
        }
    }

    /// The message that ends an upload whose whole file is `whole`, and the end of the stream.
    pub(super) async fn finish(&mut self, whole: &[u8]) {
        let message = json!({"finish": {
            "bytes": whole.len(),
            "blake3": blake3::hash(whole).to_hex().as_str(),
            "mode": 0o640,
            "modified": null,
            "sync": false,
        }});

        self.send
            .write_all(&frame(b'J', message.to_string().as_bytes()))
            .await
            .unwrap();
        self.send.finish().unwrap();
    }

    /// Reads until the device says `have`: how far the file is written.
    pub(super) async fn until_have(&mut self, have: usize) {
        loop {
            match self.said().await {
                Said::Json(message) if message["have"] == have => return,
                Said::Json(message) if message["have"].is_u64() => {}
                other => panic!("waiting for have {have}: {other:?}"),
            }
        }
    }

    /// Reads until the answer that ends the upload, which is whatever the device says besides how far the file is written.
    pub(super) async fn until_answer(&mut self) -> Value {
        loop {
            match self.said().await {
                Said::Json(message) if message["have"].is_u64() => {}
                Said::Json(message) => return message,
                other => panic!("waiting for the answer: {other:?}"),
            }
        }
    }

    /// Resets the sending half of the stream with `code`, and leaves the connection as it is.
    pub(super) fn reset(&mut self, code: u32) {
        self.send.reset(VarInt::from_u32(code)).unwrap();
    }

    /// Cuts the connection as one that is lost is, and leaves the device to find out.
    pub(super) fn cut(self) {
        self.conn.close(VarInt::from_u32(77), b"cut");
    }
}

/// Waits until `rig`'s owner has `count` uploads of the viewer parked.
pub(super) async fn parked(rig: &Rig, count: usize) {
    let (ctx, viewer) = (&rig.owner.link.ctx, rig.viewer.id());

    wait_until("the uploads are parked", || ctx.parking.count(&viewer) == count).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cut_upload_is_kept_and_goes_on_from_the_bytes_the_device_wrote() {
    let rig = Rig::new().await;
    rig.share_writable();
    let bytes = content(700_000);

    let (mut up, token) = Raw::begin(&rig, "/Photos/r.bin").await;
    up.data(&bytes[..262_144]).await;
    up.data(&bytes[262_144..400_000]).await;
    up.until_have(400_000).await;
    up.cut();
    parked(&rig, 1).await;

    // The partial file is there, and is the device's until it is taken up or removed.
    assert_eq!(fs::metadata(rig.shared.join("r.bin")).unwrap().len(), 400_000);

    let mut again = Raw::resume(&rig, "/Photos/r.bin", &token).await;
    assert_eq!(again.said().await, Said::Json(json!({"resumed": {"have": 400_000}})));
    again.data(&bytes[400_000..]).await;
    again.finish(&bytes).await;

    let written = again.until_answer().await;
    assert_eq!(written["written"]["meta"]["size"], 700_000);
    assert_eq!(again.said().await, Said::End);
    assert_eq!(fs::read(rig.shared.join("r.bin")).unwrap(), bytes);
    assert_eq!(names_in(&rig.shared), ["r.bin"]);
    assert_eq!(rig.owner.link.ctx.parking.total(), 0);

    // A file that is whole is not parked: its token opens nothing any more.
    let mut late = Raw::resume(&rig, "/Photos/r.bin", &token).await;
    assert_eq!(late.said().await, Said::Json(json!({"error": "notFound"})));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_device_says_how_far_the_file_is_written_as_it_goes() {
    let rig = Rig::new().await;
    rig.share_writable();
    let bytes = content(3 << 20);

    let (mut up, _token) = Raw::begin(&rig, "/Photos/acks.bin").await;
    up.data(&bytes).await;

    let mut said = vec![0u64];
    while *said.last().unwrap() < bytes.len() as u64 {
        let Said::Json(message) = up.said().await else {
            panic!("the stream ended");
        };
        said.push(message["have"].as_u64().unwrap());
    }

    // Only ever forward, and never by a good deal more than a mebibyte at a time.
    assert!(
        said.windows(2)
            .all(|pair| pair[0] < pair[1] && pair[1] - pair[0] <= 2 << 20)
    );
    assert_eq!(said.last(), Some(&(bytes.len() as u64)));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_token_is_taken_up_by_one_connection_at_a_time() {
    let rig = Rig::new().await;
    rig.share_writable();
    let bytes = content(500_000);

    let (mut up, token) = Raw::begin(&rig, "/Photos/one.bin").await;
    up.data(&bytes[..300_000]).await;
    up.until_have(300_000).await;

    // The first connection still runs: the device has not seen it lost, and the token is taken.
    let mut early = Raw::resume(&rig, "/Photos/one.bin", &token).await;
    assert_eq!(early.said().await, Said::Json(json!({"error": "busy"})));
    drop(early);

    up.cut();
    parked(&rig, 1).await;
    let mut first = Raw::resume(&rig, "/Photos/one.bin", &token).await;
    assert_eq!(first.said().await, Said::Json(json!({"resumed": {"have": 300_000}})));

    let mut second = Raw::resume(&rig, "/Photos/one.bin", &token).await;
    assert_eq!(second.said().await, Said::Json(json!({"error": "busy"})));

    first.data(&bytes[300_000..]).await;
    first.finish(&bytes).await;
    assert!(first.until_answer().await["written"].is_object());
    assert_eq!(fs::read(rig.shared.join("one.bin")).unwrap(), bytes);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_resumed_upload_that_is_cut_again_is_parked_again() {
    let rig = Rig::new().await;
    rig.share_writable();
    let bytes = content(900_000);

    let (mut up, token) = Raw::begin(&rig, "/Photos/twice.bin").await;
    up.data(&bytes[..262_144]).await;
    up.until_have(262_144).await;
    up.cut();
    parked(&rig, 1).await;

    let mut again = Raw::resume(&rig, "/Photos/twice.bin", &token).await;
    assert_eq!(again.said().await, Said::Json(json!({"resumed": {"have": 262_144}})));
    again.data(&bytes[262_144..600_000]).await;
    again.until_have(600_000).await;
    again.cut();
    parked(&rig, 1).await;

    let mut last = Raw::resume(&rig, "/Photos/twice.bin", &token).await;
    assert_eq!(last.said().await, Said::Json(json!({"resumed": {"have": 600_000}})));
    last.data(&bytes[600_000..]).await;
    last.finish(&bytes).await;

    assert!(last.until_answer().await["written"].is_object());
    assert_eq!(fs::read(rig.shared.join("twice.bin")).unwrap(), bytes);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_is_not_the_one_that_was_sent_is_refused_at_the_end_and_removed() {
    let rig = Rig::new().await;
    rig.share_writable();
    let bytes = content(500_000);
    let mut changed = bytes.clone();
    changed[10] ^= 1;

    let (mut up, token) = Raw::begin(&rig, "/Photos/lie.bin").await;
    up.data(&bytes[..262_144]).await;
    up.until_have(262_144).await;
    up.cut();
    parked(&rig, 1).await;

    // What the device hashed is what it wrote: a whole file that says other bytes is damaged, whatever it claims.
    let mut again = Raw::resume(&rig, "/Photos/lie.bin", &token).await;
    assert_eq!(again.said().await, Said::Json(json!({"resumed": {"have": 262_144}})));
    again.data(&bytes[262_144..]).await;
    again.finish(&changed).await;

    assert_eq!(again.until_answer().await, json!({"error": "damaged"}));
    wait_until("the file is removed", || names_in(&rig.shared).is_empty()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_resume_for_another_path_is_refused_and_the_file_is_removed() {
    let rig = Rig::new().await;
    rig.share_writable();

    let (mut up, token) = Raw::begin(&rig, "/Photos/a.bin").await;
    up.data(&content(300_000)).await;
    up.until_have(300_000).await;
    up.cut();
    parked(&rig, 1).await;

    let mut wrong = Raw::resume(&rig, "/Photos/b.bin", &token).await;

    assert_eq!(wrong.said().await, Said::Json(json!({"error": "invalidInput"})));
    wait_until("the file is removed", || names_in(&rig.shared).is_empty()).await;
    assert_eq!(rig.owner.link.ctx.parking.total(), 0);
}

/// A rig that shares a writable folder with a site that tries again every 50 ms, and has the limits of `limits` otherwise.
pub(super) async fn writable_rig(limits: Limits) -> Rig {
    let rig = Rig::new().await;
    rig.share_writable();
    rig.site.set_limits(Limits {
        retry: Duration::from_millis(50),
        ..limits
    });

    rig
}

/// Uploads `bytes` as the new file `name` of the device on a thread that runs `steps` on the writer, which must write all of
/// them (it is given the bytes, the site, and the service of the device), and finishes the file. Checks that the file is
/// what was sent, that nothing else is left beside it and nothing waits, and gives how many `upload` and `resume` requests the
/// device was asked.
async fn uploaded_with<F>(rig: &Rig, name: &str, bytes: &[u8], steps: F) -> usize
where
    F: FnOnce(&mut dyn RemoteWriter, &[u8], &DeviceSite, &Ctx) + Send + 'static,
{
    let (site, data, at) = (rig.fs(), bytes.to_vec(), format!("/Photos/{name}"));
    let (cutting, ctx) = (Arc::clone(&rig.site), Arc::clone(&rig.owner.link.ctx));

    let written = with(&site, move |site| {
        let mut writer = site.create_new(&path(&at), 0o600).unwrap();
        steps(&mut *writer, &data, &cutting, &ctx);

        writer.finish(&end(0o640, Some(1_600_000_000)), &AtomicBool::new(false))
    })
    .await;

    assert_eq!(written.meta.unwrap().size, bytes.len() as u64);
    let on_disk = fs::read(rig.shared.join(name)).unwrap();
    assert!(
        on_disk == bytes,
        "{} bytes on the disk of {}",
        on_disk.len(),
        bytes.len()
    );
    assert_eq!(names_in(&rig.shared), [name]);
    assert_eq!(rig.owner.link.ctx.parking.total(), 0);

    rig.owner.link.ctx.hooks.uploads_asked.load(Ordering::Relaxed)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_writer_whose_connection_is_cut_makes_a_new_one_and_the_file_arrives_whole() {
    let rig = writable_rig(Limits::default()).await;
    let bytes = content(6 * 1024 * 1024 + 123);

    let asked = uploaded_with(&rig, "big.bin", &bytes, |writer, data, cutting, ctx| {
        let never = AtomicBool::new(false);

        writer.write(&data[..2_000_000], &never).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        cutting.sever();

        // The connection is made again and the file taken up (a second request to the device) before the next cut.
        writer.write(&data[2_000_000..4_500_000], &never).unwrap();
        while ctx.hooks.uploads_asked.load(Ordering::Relaxed) < 2 {
            std::thread::sleep(Duration::from_millis(10));
        }
        cutting.sever();

        writer.write(&data[4_500_000..], &never).unwrap();
    })
    .await;

    assert!(asked >= 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_writer_whose_connection_goes_silent_without_closing_makes_a_new_one_and_the_file_arrives_whole() {
    let rig = writable_rig(Limits {
        stall: Duration::from_millis(500),
        ..Limits::default()
    })
    .await;
    let bytes = content(14 * 1024 * 1024 + 77);
    let shared = rig.shared.clone();

    let asked = uploaded_with(&rig, "silent.bin", &bytes, move |writer, data, _, ctx| {
        let never = AtomicBool::new(false);

        writer.write(&data[..1_000_000], &never).unwrap();
        // Whole frames are sent as they fill; what is short of one is held by the writer.
        while fs::metadata(shared.join("silent.bin")).map_or(true, |meta| meta.len() < 500_000) {
            std::thread::sleep(Duration::from_millis(10));
        }

        // The device takes nothing more and says nothing for a while, and its connection stays open: the writer gives up
        // the stream, and goes on with the file on another one of the same connection.
        ctx.hooks.black_hole_ms.store(2_000, Ordering::Release);
        for part in data[1_000_000..].chunks(262_144) {
            writer.write(part, &never).unwrap();
        }
    })
    .await;

    assert!(asked >= 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_writer_sends_again_what_the_device_had_not_written_when_the_connection_was_cut() {
    let rig = writable_rig(Limits::default()).await;
    let bytes = content(3_000_000);

    let asked = uploaded_with(&rig, "held.bin", &bytes, |writer, data, cutting, ctx| {
        let never = AtomicBool::new(false);

        // The disk of the device does not take a byte, so nothing of what was sent is told written when the connection is cut.
        ctx.hooks.hang_write.store(true, Ordering::Release);
        writer.write(&data[..2_500_000], &never).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        cutting.sever();
        ctx.hooks.hang_write.store(false, Ordering::Release);

        writer.write(&data[2_500_000..], &never).unwrap();
    })
    .await;

    assert!(asked >= 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_empty_file_is_uploaded_through_the_path_that_can_go_on() {
    let rig = Rig::new().await;
    rig.share_writable();
    let site = rig.fs();

    let written = with(&site, |site| {
        let never = AtomicBool::new(false);

        site.create_new(&path("/Photos/none.bin"), 0o600)
            .unwrap()
            .finish(&end(0o640, Some(1_600_000_000)), &never)
    })
    .await;

    assert_eq!(written.meta.unwrap().size, 0);
    assert_eq!(fs::read(rig.shared.join("none.bin")).unwrap(), Vec::<u8>::new());
    assert_eq!(rig.owner.link.ctx.parking.total(), 0);
    assert_eq!(rig.owner.link.ctx.hooks.uploads_asked.load(Ordering::Relaxed), 1);
}
