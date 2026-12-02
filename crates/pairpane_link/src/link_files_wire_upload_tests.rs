//! An upload spoken by hand on the files protocol: what is made, what the device says back, and every way it ends.

use std::fs;
use std::time::Duration;

use iroh::endpoint::{Connection, RecvStream, SendStream};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use tokio::time::timeout;

use super::files_tests::Rig;
use super::files_upload_tests::gone;
use super::files_wire_tests::{ask, error, frame, open_stream};

/// What the device sent on the stream of an upload.
#[derive(Debug, PartialEq)]
enum Heard {
    Json(Value),
    Data(Vec<u8>),
    End,
    Reset,
}

/// An upload spoken by hand: the connection is kept for as long as the session is.
struct Session {
    _conn: Connection,
    send: SendStream,
    recv: RecvStream,
}

impl Session {
    /// Asks to make the file `at`, which the device must say it made.
    async fn begin(rig: &Rig, at: &str) -> Self {
        let mut session = Self::request(rig, json!({"op": "create", "path": at})).await;

        assert_eq!(session.heard().await, Heard::Json(json!({"created": {}})), "{at}");

        session
    }

    /// Sends `request` and leaves the stream open.
    async fn request(rig: &Rig, request: Value) -> Self {
        let (conn, mut send, recv) = open_stream(rig).await;
        send.write_all(&frame(b'J', request.to_string().as_bytes()))
            .await
            .unwrap();

        Self {
            _conn: conn,
            send,
            recv,
        }
    }

    async fn send(&mut self, bytes: &[u8]) {
        self.send.write_all(bytes).await.unwrap();
    }

    async fn data(&mut self, bytes: &[u8]) {
        self.send(&frame(b'D', bytes)).await;
    }

    async fn json(&mut self, value: Value) {
        self.send(&frame(b'J', value.to_string().as_bytes())).await;
    }

    /// The message that ends an upload of `bytes`, as it should be.
    async fn finish(&mut self, bytes: &[u8], mode: u32, modified: Option<u32>) {
        self.json(json!({"finish": {
            "bytes": bytes.len(),
            "blake3": blake3::hash(bytes).to_hex().as_str(),
            "mode": mode,
            "modified": modified,
            "sync": false,
        }}))
        .await;
    }

    fn end(&mut self) {
        self.send.finish().unwrap();
    }

    async fn heard(&mut self) -> Heard {
        let reading = async {
            let mut head = [0u8; 5];
            match self.recv.read_exact(&mut head).await {
                Ok(()) => {}
                Err(iroh::endpoint::ReadExactError::FinishedEarly(0)) => return Heard::End,
                Err(_) => return Heard::Reset,
            }

            let mut body = vec![0u8; u32::from_be_bytes([head[1], head[2], head[3], head[4]]) as usize];
            if self.recv.read_exact(&mut body).await.is_err() {
                return Heard::Reset;
            }

            if head[0] == b'J' {
                Heard::Json(serde_json::from_slice(&body).unwrap())
            } else {
                Heard::Data(body)
            }
        };

        timeout(Duration::from_secs(10), reading).await.unwrap()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_upload_is_created_taken_checked_and_written() {
    let rig = Rig::new().await;
    rig.share_writable();
    let bytes: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();

    let mut session = Session::begin(&rig, "/Photos/up.bin").await;
    session.data(&bytes[..262_144]).await;
    session.data(&bytes[262_144..]).await;
    session.finish(&bytes, 0o640, Some(1_600_000_000)).await;
    session.end();

    let Heard::Json(written) = session.heard().await else {
        panic!("no answer");
    };
    assert_eq!(session.heard().await, Heard::End);
    assert_eq!(written["written"]["meta"]["kind"], "file");
    assert_eq!(written["written"]["meta"]["size"], 300_000);
    assert_eq!(written["written"]["meta"]["modified"], 1_600_000_000_000i64);
    assert_eq!(written["written"]["metaSet"], true);
    assert_eq!(written["written"]["synced"], false);
    assert_eq!(fs::read(rig.shared.join("up.bin")).unwrap(), bytes);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_upload_that_is_not_ended_as_it_should_be_leaves_no_file() {
    let rig = Rig::new().await;
    rig.share_writable();
    let bytes = b"some bytes".to_vec();
    let at = rig.shared.join("up.bin");

    // The stream ends, and nothing says the file is whole.
    let mut session = Session::begin(&rig, "/Photos/up.bin").await;
    session.data(&bytes).await;
    session.end();
    assert_eq!(session.heard().await, Heard::Json(json!({"error": "invalidInput"})));
    gone(&at).await;

    // The stream is reset.
    let mut session = Session::begin(&rig, "/Photos/up.bin").await;
    session.data(&bytes).await;
    session.send.reset(iroh::endpoint::VarInt::from_u32(1)).unwrap();
    gone(&at).await;
    drop(session);

    // The count or the hash is not the bytes'.
    for (count, hash) in [
        (bytes.len() + 1, blake3::hash(&bytes)),
        (bytes.len() - 1, blake3::hash(&bytes)),
        (bytes.len(), blake3::hash(b"other bytes")),
    ] {
        let mut session = Session::begin(&rig, "/Photos/up.bin").await;
        session.data(&bytes).await;
        session
            .json(json!({"finish": {
                "bytes": count, "blake3": hash.to_hex().as_str(), "mode": 420, "modified": null, "sync": false,
            }}))
            .await;
        session.end();

        assert_eq!(
            session.heard().await,
            Heard::Json(json!({"error": "damaged"})),
            "{count}"
        );
        gone(&at).await;
    }

    // Something that is not the end of an upload, or comes after it.
    let wrong: [Value; 3] = [
        json!({"nope": {}}),
        json!({"finish": {"bytes": 10, "blake3": blake3::hash(&bytes).to_hex().as_str(), "mode": 420, "modified": null, "sync": false, "extra": 1}}),
        json!({"finish": {"bytes": 10}}),
    ];
    for message in wrong {
        let mut session = Session::begin(&rig, "/Photos/up.bin").await;
        session.data(&bytes).await;
        session.json(message.clone()).await;
        session.end();

        assert_eq!(
            session.heard().await,
            Heard::Json(json!({"error": "invalidInput"})),
            "{message}"
        );
        gone(&at).await;
    }

    let mut session = Session::begin(&rig, "/Photos/up.bin").await;
    session.data(&bytes).await;
    session.finish(&bytes, 0o600, None).await;
    session.data(b"more").await;
    session.end();
    assert_eq!(session.heard().await, Heard::Json(json!({"error": "invalidInput"})));
    gone(&at).await;

    assert!(fs::read_dir(&rig.shared).unwrap().next().is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_frame_that_breaks_the_limits_of_an_upload_ends_it_and_removes_the_file() {
    let rig = Rig::new().await;
    rig.share_writable();
    let at = rig.shared.join("up.bin");
    let length = |kind: u8, length: u32| {
        let mut bytes = vec![kind];
        bytes.extend_from_slice(&length.to_be_bytes());

        bytes
    };

    // A frame of bytes longer than a frame may be, one with none, a message longer than a message may be, a type that does not
    // exist, and a frame that is claimed and not sent (the stream ends in it).
    for broken in [
        length(b'D', 262_145),
        length(b'D', 0),
        length(b'J', 65 * 1024),
        frame(b'Z', b"{}"),
        {
            let mut bytes = length(b'D', 100);
            bytes.extend_from_slice(b"short");

            bytes
        },
    ] {
        let mut session = Session::begin(&rig, "/Photos/up.bin").await;
        session.data(b"first").await;
        session.send(&broken).await;
        session.end();

        // The device may say why, and ends the stream either way.
        loop {
            match session.heard().await {
                Heard::Json(message) => assert_eq!(message, json!({"error": "invalidInput"})),
                Heard::Data(_) => panic!("data"),
                Heard::End | Heard::Reset => break,
            }
        }
        gone(&at).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_was_finished_is_kept_and_a_second_upload_to_its_name_is_refused() {
    let rig = Rig::new().await;
    rig.share_writable();
    let mut first = Session::begin(&rig, "/Photos/up.bin").await;
    first.data(b"abc").await;
    first.finish(b"abc", 0o600, None).await;
    first.end();
    assert!(matches!(first.heard().await, Heard::Json(_)));

    let again = ask(&rig, json!({"op": "create", "path": "/Photos/up.bin"})).await;

    assert_eq!(again.json(), error("alreadyExists"));
    assert_eq!(fs::read(rig.shared.join("up.bin")).unwrap(), b"abc");
}
