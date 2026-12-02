//! The files protocol as it is on the wire, spoken by hand: what an answer holds, what a request may be, and what is done
//! with one that is not allowed.

use std::fs;
use std::time::Duration;

use pairpane_core::model::ShareAccess;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use tokio::time::timeout;

use super::files_tests::Rig;
use crate::files::FILES_ALPN;

/// What came back on a stream: the frames, and whether the stream ended cleanly (and not by a reset).
struct Answer {
    frames: Vec<(u8, Vec<u8>)>,
    clean: bool,
}

impl Answer {
    fn json(&self) -> Vec<Value> {
        self.frames
            .iter()
            .filter(|(kind, _)| *kind == b'J')
            .map(|(_, body)| serde_json::from_slice(body).unwrap())
            .collect()
    }

    fn data(&self) -> Vec<u8> {
        self.frames
            .iter()
            .filter(|(kind, _)| *kind == b'D')
            .flat_map(|(_, body)| body.clone())
            .collect()
    }
}

fn frame(kind: u8, body: &[u8]) -> Vec<u8> {
    let mut bytes = vec![kind];
    bytes.extend_from_slice(&(body.len() as u32).to_be_bytes());
    bytes.extend_from_slice(body);

    bytes
}

/// Sends `bytes` on a new stream of a new connection from the viewer to the owner and takes what comes back.
async fn exchange(rig: &Rig, bytes: Vec<u8>) -> Answer {
    let ctx = &rig.viewer.link.ctx;
    let conn = ctx
        .endpoint
        .connect(ctx.dial(rig.owner.id(), &rig.owner.target().addrs), FILES_ALPN)
        .await
        .unwrap();
    let (mut send, mut recv) = conn.open_bi().await.unwrap();
    send.write_all(&bytes).await.unwrap();
    send.finish().unwrap();

    let mut answer = Answer {
        frames: Vec::new(),
        clean: false,
    };
    let reading = async {
        loop {
            let mut head = [0u8; 5];
            match recv.read_exact(&mut head).await {
                Ok(()) => {}
                Err(iroh::endpoint::ReadExactError::FinishedEarly(0)) => {
                    answer.clean = true;
                    return;
                }
                Err(_) => return,
            }

            let mut body = vec![0u8; u32::from_be_bytes([head[1], head[2], head[3], head[4]]) as usize];
            if recv.read_exact(&mut body).await.is_err() {
                return;
            }
            answer.frames.push((head[0], body));
        }
    };
    timeout(Duration::from_secs(10), reading).await.unwrap();

    answer
}

async fn ask(rig: &Rig, request: Value) -> Answer {
    exchange(rig, frame(b'J', request.to_string().as_bytes())).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_from_an_offset_sends_the_rest_with_its_hash() {
    let rig = Rig::new().await;
    let content: Vec<u8> = (0..600_000u32).map(|i| (i % 251) as u8).collect();
    fs::write(rig.shared.join("big.bin"), &content).unwrap();
    rig.share();

    let answer = ask(
        &rig,
        json!({"op": "read", "path": "/Photos/big.bin", "offset": 300_001}),
    )
    .await;

    let messages = answer.json();
    assert!(answer.clean);
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0]["opened"]["meta"]["kind"], "file");
    assert_eq!(messages[0]["opened"]["meta"]["size"], 600_000);
    assert_eq!(answer.data(), content[300_001..]);
    assert!(
        answer
            .frames
            .iter()
            .all(|(kind, body)| *kind != b'D' || (1..=262_144).contains(&body.len()))
    );
    let end = &messages[1]["end"];
    assert_eq!(end["bytes"], 299_999);
    assert_eq!(end["blake3"], blake3::hash(&content[300_001..]).to_hex().as_str());
    assert_eq!(end["meta"]["size"], 600_000);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_at_the_end_is_empty_and_one_past_it_is_refused() {
    let rig = Rig::new().await;
    fs::write(rig.shared.join("a.txt"), b"abc").unwrap();
    rig.share();

    let at_end = ask(&rig, json!({"op": "read", "path": "/Photos/a.txt", "offset": 3})).await;
    let past = ask(&rig, json!({"op": "read", "path": "/Photos/a.txt", "offset": 4})).await;

    assert!(at_end.data().is_empty());
    assert_eq!(at_end.json()[1]["end"]["bytes"], 0);
    assert_eq!(at_end.json()[1]["end"]["blake3"], blake3::hash(b"").to_hex().as_str());
    assert_eq!(past.json(), [json!({"error": "invalidInput"})]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_listing_and_a_look_are_answered_in_json() {
    let rig = Rig::new().await;
    fs::write(rig.shared.join("a.txt"), b"abc").unwrap();
    rig.share();

    let listing = ask(&rig, json!({"op": "readDir", "path": "/Photos"})).await;
    let found = ask(&rig, json!({"op": "lstat", "path": "/Photos/a.txt"})).await;
    let missing = ask(&rig, json!({"op": "stat", "path": "/Photos/none"})).await;

    let pages = listing.json();
    assert_eq!(pages.len(), 2);
    assert_eq!(pages[0]["entries"][0]["name"], "a.txt");
    assert_eq!(pages[0]["entries"][0]["meta"]["size"], 3);
    assert_eq!(pages[1], json!({"end": null}));
    assert_eq!(found.json()[0]["meta"]["kind"], "file");
    assert_eq!(missing.json(), [json!({"meta": null})]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_that_is_not_allowed_is_told_by_kind_and_nothing_else() {
    let rig = Rig::new().await;
    fs::write(rig.shared.join("a.txt"), b"abc").unwrap();
    rig.share();
    rig.set_access(ShareAccess::Folders);
    let error = |kind: &str| [json!({ "error": kind })];

    for bad_path in [
        "/Inbox/../Photos",
        "/Photos//a.txt",
        "Photos/a.txt",
        "/Photos/./a.txt",
        "/Photos/a.txt/",
        "/Photos/a\u{0}b",
    ] {
        let answer = ask(&rig, json!({"op": "stat", "path": bad_path})).await;
        assert_eq!(answer.json(), error("invalidInput"), "{bad_path:?}");
    }

    let long = format!("/Photos/{}", "a/".repeat(2100));
    let cases = [
        (json!({"op": "readDir", "path": "/Elsewhere"}), "notFound"),
        (json!({"op": "readDir", "path": "/photos"}), "notFound"),
        (json!({"op": "delete", "path": "/Photos/a.txt"}), "unsupported"),
        (
            json!({"op": "stat", "path": "/Photos/a.txt", "extra": 1}),
            "invalidInput",
        ),
        (json!({"op": "read", "path": "/Photos/a.txt"}), "invalidInput"),
        (json!({"op": "read", "path": "/Photos", "offset": 0}), "notAFile"),
        (json!({"op": "readDir", "path": "/Photos/a.txt"}), "notAFolder"),
        (json!({"op": "stat", "path": long}), "invalidInput"),
        (json!([1, 2]), "invalidInput"),
    ];
    for (request, kind) in cases {
        let answer = ask(&rig, request.clone()).await;
        assert_eq!(answer.json(), error(kind), "{request}");
        assert!(answer.clean);
    }

    let not_json = exchange(&rig, frame(b'J', b"{ nope")).await;
    assert_eq!(not_json.json(), error("invalidInput"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_frame_that_breaks_the_limits_gets_the_stream_reset() {
    let rig = Rig::new().await;

    // A request over 16 KiB, claimed and never sent: it is refused before it is read.
    let too_long = {
        let mut bytes = vec![b'J'];
        bytes.extend_from_slice(&(17 * 1024u32).to_be_bytes());
        bytes
    };
    // A frame of file bytes where a request belongs, and a type that does not exist.
    let wrong_kind = frame(b'D', b"x");
    let unknown = frame(b'Z', b"{}");

    for bytes in [too_long, wrong_kind, unknown] {
        let answer = exchange(&rig, bytes).await;

        assert!(!answer.clean);
        assert!(answer.frames.is_empty());
    }

    // The connection of the same device still works afterwards.
    assert!(ask(&rig, json!({"op": "readDir", "path": "/"})).await.clean);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_listing_holds_no_path_of_this_computer() {
    let rig = Rig::new().await;
    fs::write(rig.shared.join("a.txt"), b"abc").unwrap();
    rig.share();
    let secret = rig.area.path().to_str().unwrap().to_owned();

    let mut everything = Vec::new();
    for request in [
        json!({"op": "readDir", "path": "/"}),
        json!({"op": "readDir", "path": "/Photos"}),
        json!({"op": "lstat", "path": "/Photos"}),
        json!({"op": "readDir", "path": "/Photos/missing"}),
        json!({"op": "read", "path": "/Photos/a.txt", "offset": 0}),
    ] {
        everything.extend(
            ask(&rig, request)
                .await
                .frames
                .into_iter()
                .filter(|(kind, _)| *kind == b'J')
                .flat_map(|(_, body)| body),
        );
    }

    let text = String::from_utf8(everything).unwrap();
    assert!(!text.contains(&secret), "{text}");
}
