//! Sending the clipboard: a sender and a receiver, paired, on the loopback address. What the receiver's sink is given, what
//! the sender is told, and who may send.

use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pretty_assertions::assert_eq;
use serde_json::json;
use tempfile::TempDir;
use tokio::time::timeout;

use super::files_upload_tests::content;
use super::tests::Node;
use crate::clip::{CLIP_FILE_NAME, ClipContent, ClipOrigin, ClipRefusal, ClipSink, Wanted};
use crate::error::Error;

/// A sink that keeps what it is given, and answers as it was told.
#[derive(Default)]
pub(super) struct Recorder {
    pub(super) got: Mutex<Vec<(String, ClipContent)>>,
    /// How each of them came, in the same order.
    pub(super) origins: Mutex<Vec<ClipOrigin>>,
    pub(super) answer: Mutex<Option<ClipRefusal>>,
    pub(super) delay: Mutex<Duration>,
    /// How many calls began, and how many ended.
    pub(super) began: AtomicUsize,
    pub(super) ended: AtomicUsize,
}

/// Like a sink that writes the system clipboard after a wait: it asks whether the clipboard is wanted once it has waited.
impl ClipSink for Recorder {
    fn put(&self, from_name: &str, clip: ClipContent, origin: ClipOrigin, wanted: &Wanted) -> Result<(), ClipRefusal> {
        self.began.fetch_add(1, Ordering::SeqCst);
        std::thread::sleep(*crate::link::ctx::lock(&self.delay));
        let put = if wanted.is_wanted() {
            crate::link::ctx::lock(&self.got).push((from_name.to_owned(), clip));
            crate::link::ctx::lock(&self.origins).push(origin);
            Ok(())
        } else {
            Err(ClipRefusal::NotWanted)
        };
        self.ended.fetch_add(1, Ordering::SeqCst);
        put?;

        match *crate::link::ctx::lock(&self.answer) {
            Some(refusal) => Err(refusal),
            None => Ok(()),
        }
    }
}

impl Recorder {
    pub(super) fn taken(&self) -> Vec<(String, ClipContent)> {
        crate::link::ctx::lock(&self.got).clone()
    }

    pub(super) fn origins(&self) -> Vec<ClipOrigin> {
        crate::link::ctx::lock(&self.origins).clone()
    }
}

/// A receiver with a sink, and a sender that is paired with it.
pub(super) struct Rig {
    pub(super) sender: Node,
    pub(super) receiver: Node,
    pub(super) sink: Arc<Recorder>,
}

impl Rig {
    pub(super) async fn new() -> Self {
        Self::with(|_| {}).await
    }

    pub(super) async fn with(change: impl FnOnce(&mut crate::link::LinkConfig)) -> Self {
        Self::build(Node::start_with("laptop", change).await).await
    }

    /// A rig whose receiver keeps its data in `dir`, which may hold a clipboard file already.
    pub(super) async fn in_dir(dir: TempDir) -> Self {
        Self::build(Node::start_in(dir, "laptop", |_| {}).await).await
    }

    async fn build(receiver: Node) -> Self {
        let sender = Node::start("desktop").await;
        receiver.pair_with(&sender).await;
        let sink = Arc::new(Recorder::default());
        receiver.link.set_clip_sink(sink.clone()).unwrap();

        Self { sender, receiver, sink }
    }

    pub(super) async fn send(&self, content: &ClipContent) -> Result<(), Error> {
        timeout(
            Duration::from_secs(20),
            self.sender.link.send_clip(&self.receiver.id(), content),
        )
        .await
        .expect("the send did not end")
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_text_arrives_as_it_was_and_the_sink_is_told_who_sent_it() {
    let rig = Rig::new().await;
    let text = ClipContent::Text("Zażółć gęślą jaźń \u{1F600}".to_owned());

    rig.send(&text).await.unwrap();

    assert_eq!(rig.sink.taken(), vec![("desktop".to_owned(), text)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn formatted_text_arrives_with_its_plain_text_or_without_it() {
    let rig = Rig::new().await;
    let with_alt = ClipContent::Html {
        html: "<b>bold</b> and <i>more</i>".to_owned(),
        alt: Some("bold and more".to_owned()),
    };
    let alone = ClipContent::Html {
        html: "<p>only</p>".to_owned(),
        alt: None,
    };

    rig.send(&with_alt).await.unwrap();
    rig.send(&alone).await.unwrap();

    let taken: Vec<_> = rig.sink.taken().into_iter().map(|(_, clip)| clip).collect();
    assert_eq!(taken, vec![with_alt, alone]);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_empty_plain_text_beside_formatted_text_is_left_out() {
    let rig = Rig::new().await;

    rig.send(&ClipContent::Html {
        html: "<p>x</p>".to_owned(),
        alt: Some(String::new()),
    })
    .await
    .unwrap();

    assert_eq!(
        rig.sink.taken()[0].1,
        ClipContent::Html {
            html: "<p>x</p>".to_owned(),
            alt: None
        }
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn control_characters_never_reach_the_sink_but_tabs_and_line_ends_do() {
    let rig = Rig::new().await;
    let dirty = "echo hi\u{1b}[201~; rm -rf ~\u{9b}31m\u{7}\ttab\r\nnext";
    let clean = "echo hi[201~; rm -rf ~31m\ttab\r\nnext";

    rig.send(&ClipContent::Text(dirty.to_owned())).await.unwrap();
    rig.send(&ClipContent::Html {
        html: format!("<p>{dirty}</p>"),
        alt: Some(dirty.to_owned()),
    })
    .await
    .unwrap();

    let taken: Vec<_> = rig.sink.taken().into_iter().map(|(_, clip)| clip).collect();
    assert_eq!(
        taken,
        vec![
            ClipContent::Text(clean.to_owned()),
            ClipContent::Html {
                html: format!("<p>{clean}</p>"),
                alt: Some(clean.to_owned())
            }
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_picture_of_several_frames_arrives_byte_for_byte() {
    let rig = Rig::new().await;
    // More than two frames of 256 KiB, and not a text.
    let png = ClipContent::Png(content(700_001));

    rig.send(&png).await.unwrap();

    assert_eq!(rig.sink.taken(), vec![("desktop".to_owned(), png)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_text_of_the_largest_size_is_taken() {
    let rig = Rig::new().await;
    let text = ClipContent::Text("a".repeat(crate::clip::MAX_TEXT_BYTES));

    rig.send(&text).await.unwrap();

    assert_eq!(rig.sink.taken()[0].1, text);
}

#[tokio::test(flavor = "multi_thread")]
async fn what_is_too_large_or_empty_is_refused_by_the_sender_before_any_connection() {
    let rig = Rig::new().await;
    // With the receiver gone, a dial would take longer than the wait below.
    let receiver = rig.receiver.id();
    rig.receiver.link.shutdown().await;
    let too_large = [
        ClipContent::Text("a".repeat(crate::clip::MAX_TEXT_BYTES + 1)),
        ClipContent::Html {
            html: "<p>".to_owned(),
            alt: Some("a".repeat(crate::clip::MAX_TEXT_BYTES + 1)),
        },
        ClipContent::Png(vec![0; crate::clip::MAX_PNG_BYTES + 1]),
    ];

    for clip in too_large {
        let sent = timeout(Duration::from_millis(900), rig.sender.link.send_clip(&receiver, &clip)).await;

        assert!(matches!(sent, Ok(Err(Error::ClipTooLarge))), "{sent:?}");
    }
    for clip in [ClipContent::Text(String::new()), ClipContent::Png(Vec::new())] {
        let sent = timeout(Duration::from_millis(900), rig.sender.link.send_clip(&receiver, &clip)).await;

        assert!(matches!(sent, Ok(Err(Error::ClipRejected))), "{sent:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_that_is_not_paired_here_is_unknown_without_a_connection() {
    let rig = Rig::new().await;
    let stranger = Node::start("stranger").await;

    let sent = timeout(
        Duration::from_millis(900),
        rig.sender
            .link
            .send_clip(&stranger.id(), &ClipContent::Text("x".to_owned())),
    )
    .await;

    assert!(matches!(sent, Ok(Err(Error::UnknownDevice))), "{sent:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_that_does_not_accept_refuses_and_takes_the_next_once_it_is_turned_on() {
    let rig = Rig::new().await;
    let text = ClipContent::Text("hello".to_owned());
    assert!(rig.receiver.link.clip_accept(&rig.sender.id()).unwrap());

    rig.receiver.link.set_clip_accept(&rig.sender.id(), false).unwrap();
    let refused = rig.send(&text).await;
    rig.receiver.link.set_clip_accept(&rig.sender.id(), true).unwrap();
    let taken = rig.send(&text).await;

    assert!(matches!(refused, Err(Error::ClipNotAccepted)), "{refused:?}");
    taken.unwrap();
    assert_eq!(rig.sink.taken().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_choice_is_read_and_written_for_paired_devices_only() {
    let rig = Rig::new().await;
    let stranger = Node::start("stranger").await;

    assert!(matches!(
        rig.receiver.link.clip_accept(&stranger.id()),
        Err(Error::UnknownDevice)
    ));
    assert!(matches!(
        rig.receiver.link.set_clip_accept(&stranger.id(), false),
        Err(Error::UnknownDevice)
    ));
    rig.receiver.link.set_clip_accept(&rig.sender.id(), false).unwrap();
    assert!(!rig.receiver.link.clip_accept(&rig.sender.id()).unwrap());
}

#[tokio::test(flavor = "multi_thread")]
async fn unpairing_removes_the_entry_and_a_device_paired_again_is_accepted() {
    let rig = Rig::new().await;
    let file = rig.receiver.dir.path().join(CLIP_FILE_NAME);
    rig.receiver.link.set_clip_accept(&rig.sender.id(), false).unwrap();
    assert!(
        fs::read_to_string(&file)
            .unwrap()
            .contains(&rig.sender.id().to_string())
    );

    rig.receiver.link.unpair(&rig.sender.id()).unwrap();

    assert!(
        !fs::read_to_string(&file)
            .unwrap()
            .contains(&rig.sender.id().to_string())
    );
    rig.receiver.pair_with(&rig.sender).await;
    assert!(rig.receiver.link.clip_accept(&rig.sender.id()).unwrap());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_choice_that_was_not_forgotten_at_unpairing_is_not_inherited_by_a_new_pairing() {
    let rig = Rig::new().await;
    let file = rig.receiver.dir.path().join(CLIP_FILE_NAME);
    rig.receiver.link.set_clip_accept(&rig.sender.id(), false).unwrap();

    // The clipboard file cannot be written while the device is unpaired (a folder is where it is renamed to).
    let kept = fs::read(&file).unwrap();
    fs::remove_file(&file).unwrap();
    fs::create_dir(&file).unwrap();
    rig.receiver.link.unpair(&rig.sender.id()).unwrap();
    fs::remove_dir(&file).unwrap();
    fs::write(&file, kept).unwrap();
    rig.receiver.pair_with(&rig.sender).await;

    assert!(rig.receiver.link.clip_accept(&rig.sender.id()).unwrap());
    assert!(
        !fs::read_to_string(&file)
            .unwrap()
            .contains(&rig.sender.id().to_string())
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_that_unpaired_this_one_says_so_whether_or_not_it_knows_the_clipboard() {
    for without_clip in [false, true] {
        let rig = Rig::with(|config| config.without_clip = without_clip).await;
        rig.receiver.link.unpair(&rig.sender.id()).unwrap();

        let sent = rig.send(&ClipContent::Text("x".to_owned())).await;

        assert!(matches!(sent, Err(Error::NotPairedThere)), "{without_clip}: {sent:?}");
        assert_eq!(rig.sink.taken(), vec![]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_that_cannot_receive_a_clipboard_needs_an_update() {
    let rig = Rig::with(|config| config.without_clip = true).await;

    let sent = rig.send(&ClipContent::Text("x".to_owned())).await;

    assert!(matches!(sent, Err(Error::NeedsUpdate)), "{sent:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_receiver_with_no_sink_rejects_the_clipboard() {
    let receiver = Node::start("laptop").await;
    let sender = Node::start("desktop").await;
    receiver.pair_with(&sender).await;

    let sent = sender
        .link
        .send_clip(&receiver.id(), &ClipContent::Text("x".to_owned()))
        .await;

    assert!(matches!(sent, Err(Error::ClipRejected)), "{sent:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sink_that_cannot_use_the_clipboard_makes_the_sender_hear_it() {
    let rig = Rig::new().await;

    for refusal in [ClipRefusal::BadContent, ClipRefusal::Clipboard] {
        *crate::link::ctx::lock(&rig.sink.answer) = Some(refusal);

        let sent = rig.send(&ClipContent::Png(vec![1, 2, 3])).await;

        assert!(matches!(sent, Err(Error::ClipRejected)), "{refusal:?}: {sent:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_clipboard_file_of_a_newer_version_turns_every_device_away_and_cannot_be_changed() {
    let dir = TempDir::new().unwrap();
    let newer = json!({"version": 2, "devices": {}}).to_string();
    fs::write(dir.path().join(CLIP_FILE_NAME), &newer).unwrap();
    let rig = Rig::in_dir(dir).await;

    let sent = rig.send(&ClipContent::Text("x".to_owned())).await;
    let changed = rig.receiver.link.set_clip_accept(&rig.sender.id(), true);

    assert!(matches!(sent, Err(Error::ClipNotAccepted)), "{sent:?}");
    assert!(matches!(changed, Err(Error::ClipLocked)), "{changed:?}");
    assert!(!rig.receiver.link.clip_accept(&rig.sender.id()).unwrap());
    assert_eq!(
        fs::read_to_string(rig.receiver.dir.path().join(CLIP_FILE_NAME)).unwrap(),
        newer
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn after_a_damaged_clipboard_file_a_device_is_turned_away_until_it_is_turned_on() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join(CLIP_FILE_NAME), b"{ this is not json").unwrap();
    let rig = Rig::in_dir(dir).await;
    let text = ClipContent::Text("hello".to_owned());

    let before = rig.send(&text).await;
    rig.receiver.link.set_clip_accept(&rig.sender.id(), true).unwrap();
    let after = rig.send(&text).await;

    assert!(matches!(before, Err(Error::ClipNotAccepted)), "{before:?}");
    after.unwrap();
    assert!(fs::read_dir(rig.receiver.dir.path()).unwrap().flatten().any(|entry| {
        entry
            .file_name()
            .to_string_lossy()
            .starts_with("link-clipboard.json.bad-")
    }));
}

#[tokio::test(flavor = "multi_thread")]
async fn after_a_shutdown_the_clipboard_calls_are_closed() {
    let rig = Rig::new().await;
    rig.receiver.link.shutdown().await;

    assert!(matches!(
        rig.receiver.link.set_clip_accept(&rig.sender.id(), false),
        Err(Error::Closed)
    ));
    assert!(matches!(
        rig.receiver.link.clip_accept(&rig.sender.id()),
        Err(Error::Closed)
    ));
}
