//! The files protocol as it is on the wire, spoken by hand: what an answer holds, what a request may be, and what is done
//! with one that is not allowed.

use std::fs;
use std::time::Duration;

use iroh::endpoint::{Connection, RecvStream, SendStream};
use pairpane_core::model::ShareAccess;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use tokio::time::timeout;

use super::files_tests::Rig;
use crate::files::FILES_ALPN;

/// What came back on a stream: the frames, and whether the stream ended cleanly (and not by a reset).
pub(super) struct Answer {
    frames: Vec<(u8, Vec<u8>)>,
    clean: bool,
}

impl Answer {
    pub(super) fn json(&self) -> Vec<Value> {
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

pub(super) fn frame(kind: u8, body: &[u8]) -> Vec<u8> {
    let mut bytes = vec![kind];
    bytes.extend_from_slice(&(body.len() as u32).to_be_bytes());
    bytes.extend_from_slice(body);

    bytes
}

/// A new stream of a new connection from the viewer to the owner. The connection is kept for as long as it is held.
pub(super) async fn open_stream(rig: &Rig) -> (Connection, SendStream, RecvStream) {
    let ctx = &rig.viewer.link.ctx;
    let conn = ctx
        .endpoint
        .connect(ctx.dial(rig.owner.id(), &rig.owner.target().addrs), FILES_ALPN)
        .await
        .unwrap();
    let (send, recv) = conn.open_bi().await.unwrap();

    (conn, send, recv)
}

/// The text of every JSON message that the owner answers each of `requests` with, one after the other.
async fn answers_text(rig: &Rig, requests: impl IntoIterator<Item = Value>) -> String {
    let mut everything = Vec::new();
    for request in requests {
        everything.extend(
            ask(rig, request)
                .await
                .frames
                .into_iter()
                .filter(|(kind, _)| *kind == b'J')
                .flat_map(|(_, body)| body),
        );
    }

    String::from_utf8(everything).unwrap()
}

/// Sends `bytes` on a new stream of a new connection from the viewer to the owner and takes what comes back.
async fn exchange(rig: &Rig, bytes: Vec<u8>) -> Answer {
    let (_conn, mut send, mut recv) = open_stream(rig).await;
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

pub(super) async fn ask(rig: &Rig, request: Value) -> Answer {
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

    let text = answers_text(
        &rig,
        [
            json!({"op": "readDir", "path": "/"}),
            json!({"op": "readDir", "path": "/Photos"}),
            json!({"op": "lstat", "path": "/Photos"}),
            json!({"op": "readDir", "path": "/Photos/missing"}),
            json!({"op": "read", "path": "/Photos/a.txt", "offset": 0}),
        ],
    )
    .await;
    assert!(!text.contains(&secret), "{text}");
}

/// The right answer to a change that was made.
pub(super) fn done() -> Value {
    json!({"done": {}})
}

pub(super) fn error(kind: &str) -> [Value; 1] {
    [json!({ "error": kind })]
}

#[tokio::test(flavor = "multi_thread")]
async fn the_requests_that_change_things_are_answered_in_json() {
    let rig = Rig::new().await;
    fs::write(rig.shared.join("a.txt"), b"abc").unwrap();
    fs::create_dir(rig.shared.join("dir")).unwrap();
    rig.share_writable();

    let realpath = ask(&rig, json!({"op": "realpath", "path": "/Photos/dir"})).await;
    let mkdir = ask(&rig, json!({"op": "mkdir", "path": "/Photos/new", "mode": 0o755})).await;
    let rename = ask(&rig, json!({"op": "rename", "path": "/Photos/a.txt", "to": "b.txt"})).await;
    let meta = ask(
        &rig,
        json!({"op": "setFolderMeta", "path": "/Photos/new", "mode": 0o700, "modified": 1_500_000_000}),
    )
    .await;
    let meta_without_time = ask(
        &rig,
        json!({"op": "setFolderMeta", "path": "/Photos/new", "mode": 0o700, "modified": null}),
    )
    .await;
    let remove = ask(&rig, json!({"op": "remove", "path": "/Photos/b.txt"})).await;
    let rmdir = ask(&rig, json!({"op": "rmdir", "path": "/Photos/new"})).await;

    assert_eq!(realpath.json(), [json!({"path": "/Photos/dir"})]);
    for answer in [mkdir, rename, meta, meta_without_time, remove, rmdir] {
        assert_eq!(answer.json(), [done()]);
        assert!(answer.clean);
    }
    assert!(!rig.shared.join("new").exists() && !rig.shared.join("b.txt").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_that_is_refused_is_told_by_kind_and_a_server_that_has_it_never_says_unsupported() {
    let rig = Rig::new().await;
    fs::write(rig.shared.join("a.txt"), b"abc").unwrap();
    fs::create_dir(rig.shared.join("full")).unwrap();
    fs::write(rig.shared.join("full/x"), b"x").unwrap();
    rig.share_writable();
    // The Inbox has something of the user's.
    fs::create_dir_all(&rig.inbox).unwrap();
    fs::write(rig.inbox.join("old.txt"), b"old").unwrap();

    let cases = [
        (
            json!({"op": "mkdir", "path": "/Photos/a.txt", "mode": 493}),
            "alreadyExists",
        ),
        // Nothing is put at the top of the device, or taken from it: that is not told as a name that is taken, which the
        // engine would answer with another name again and again.
        (json!({"op": "mkdir", "path": "/Photos", "mode": 493}), "readOnly"),
        (json!({"op": "mkdir", "path": "/", "mode": 493}), "readOnly"),
        (json!({"op": "create", "path": "/Photos"}), "readOnly"),
        (json!({"op": "create", "path": "/Inbox"}), "readOnly"),
        (json!({"op": "create", "path": "/Photos/a.txt"}), "alreadyExists"),
        (
            json!({"op": "mkdir", "path": "/Photos/none/deeper", "mode": 493}),
            "notFound",
        ),
        (json!({"op": "mkdir", "path": "/Elsewhere/x", "mode": 493}), "notFound"),
        (json!({"op": "rmdir", "path": "/Photos/full"}), "notEmpty"),
        (json!({"op": "rmdir", "path": "/Photos/a.txt"}), "notAFolder"),
        (json!({"op": "remove", "path": "/Photos/full"}), "notAFile"),
        (json!({"op": "remove", "path": "/Photos/none"}), "notFound"),
        (json!({"op": "remove", "path": "/Photos"}), "readOnly"),
        (json!({"op": "remove", "path": "/"}), "readOnly"),
        (
            json!({"op": "rename", "path": "/Photos/a.txt", "to": "full"}),
            "alreadyExists",
        ),
        (json!({"op": "rename", "path": "/Photos/none", "to": "x"}), "notFound"),
        (
            json!({"op": "rename", "path": "/Photos/a.txt", "to": "b/c"}),
            "invalidInput",
        ),
        (
            json!({"op": "rename", "path": "/Photos/a.txt", "to": ".."}),
            "invalidInput",
        ),
        (
            json!({"op": "rename", "path": "/Photos/a.txt", "to": ""}),
            "invalidInput",
        ),
        (json!({"op": "rename", "path": "/Photos", "to": "x"}), "readOnly"),
        (
            json!({"op": "setFolderMeta", "path": "/Photos/a.txt", "mode": 420}),
            "notAFolder",
        ),
        (
            json!({"op": "setFolderMeta", "path": "/Photos/none", "mode": 420}),
            "notFound",
        ),
        (json!({"op": "realpath", "path": "/Photos/none"}), "notFound"),
        (json!({"op": "realpath", "path": "/Photos/../Inbox"}), "invalidInput"),
        // The Inbox is a drop box: what the user put there is not the device's.
        (json!({"op": "remove", "path": "/Inbox/old.txt"}), "dropBox"),
        (json!({"op": "rename", "path": "/Inbox/old.txt", "to": "x"}), "dropBox"),
        (
            json!({"op": "setFolderMeta", "path": "/Inbox/old.txt", "mode": 420}),
            "notAFolder",
        ),
    ];
    for (request, kind) in cases {
        let answer = ask(&rig, request.clone()).await;

        assert_eq!(answer.json(), error(kind), "{request}");
        assert!(answer.clean, "{request}");
    }

    rig.set_writable(false);
    for request in [
        json!({"op": "mkdir", "path": "/Photos/new", "mode": 493}),
        json!({"op": "create", "path": "/Photos/new"}),
        json!({"op": "remove", "path": "/Photos/a.txt"}),
        json!({"op": "rmdir", "path": "/Photos/full"}),
        json!({"op": "rename", "path": "/Photos/a.txt", "to": "x"}),
        json!({"op": "setFolderMeta", "path": "/Photos/full", "mode": 420}),
    ] {
        assert_eq!(ask(&rig, request.clone()).await.json(), error("readOnly"), "{request}");
    }
    assert!(rig.shared.join("a.txt").exists() && !rig.shared.join("new").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_to_change_that_does_not_fit_its_shape_is_invalid_and_changes_nothing() {
    let rig = Rig::new().await;
    fs::write(rig.shared.join("a.txt"), b"abc").unwrap();
    rig.share_writable();

    for request in [
        json!({"op": "mkdir", "path": "/Photos/x"}),
        json!({"op": "mkdir", "path": "/Photos/x", "mode": "755"}),
        json!({"op": "mkdir", "path": "/Photos/x", "mode": -1}),
        json!({"op": "mkdir", "path": "/Photos/x", "mode": 4_294_967_296u64}),
        json!({"op": "rename", "path": "/Photos/a.txt"}),
        json!({"op": "rename", "path": "/Photos/a.txt", "to": 5}),
        json!({"op": "setFolderMeta", "path": "/Photos", "mode": 420, "modified": 4_294_967_296u64}),
        json!({"op": "setFolderMeta", "path": "/Photos", "mode": 420, "modified": -1}),
        json!({"op": "remove", "path": "/Photos/a.txt", "extra": true}),
        json!({"op": "create", "path": "/Photos/x", "mode": 420}),
        json!({"op": "realpath"}),
    ] {
        assert_eq!(
            ask(&rig, request.clone()).await.json(),
            error("invalidInput"),
            "{request}"
        );
    }
    assert!(rig.shared.join("a.txt").exists());
    assert_eq!(fs::read_dir(&rig.shared).unwrap().count(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_answers_to_changes_hold_no_path_of_this_computer() {
    let rig = Rig::new().await;
    fs::write(rig.shared.join("a.txt"), b"abc").unwrap();
    rig.share_writable();
    let secret = rig.area.path().to_str().unwrap().to_owned();

    let text = answers_text(
        &rig,
        [
            json!({"op": "realpath", "path": "/Photos/a.txt"}),
            json!({"op": "realpath", "path": "/Photos/none"}),
            json!({"op": "mkdir", "path": "/Photos/x", "mode": 493}),
            json!({"op": "mkdir", "path": "/Photos/x", "mode": 493}),
            json!({"op": "rmdir", "path": "/Photos/a.txt"}),
            json!({"op": "remove", "path": "/Photos/none"}),
            json!({"op": "rename", "path": "/Photos/a.txt", "to": "x"}),
            json!({"op": "create", "path": "/Photos/x"}),
            json!({"op": "create", "path": "/Inbox/none/x"}),
        ],
    )
    .await;
    assert!(!text.contains(&secret), "{text}");
}
