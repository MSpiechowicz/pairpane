//! Keeping the clipboard in step: a clipboard that a device sends by itself is taken only when both of them chose it, and
//! the sink is told how each clipboard came.

use std::fs;
use std::sync::atomic::Ordering;
use std::time::Duration;

use pretty_assertions::assert_eq;
use tokio::time::timeout;

use crate::clip::{CLIP_FILE_NAME, ClipContent, ClipOrigin};
use crate::error::Error;
use crate::link::clip_tests::Rig;
use crate::link::files_upload_tests::wait_until;
use crate::link::tests::Node;

fn text(word: &str) -> ClipContent {
    ClipContent::Text(word.to_owned())
}

impl Rig {
    /// The sender keeps its clipboard in step with the receiver.
    fn sender_syncs(&self) {
        self.sender.link.set_clip_sync(&self.receiver.id(), true).unwrap();
    }

    /// The receiver keeps its clipboard in step with the sender.
    fn receiver_syncs(&self) {
        self.receiver.link.set_clip_sync(&self.sender.id(), true).unwrap();
    }

    async fn send_auto(&self, content: &ClipContent) -> Result<(), Error> {
        timeout(
            Duration::from_secs(20),
            self.sender.link.send_clip_auto(&self.receiver.id(), content),
        )
        .await
        .expect("the send did not end")
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn auto_clip_applied_when_both_sync() {
    let rig = Rig::new().await;
    rig.sender_syncs();
    rig.receiver_syncs();

    rig.send_auto(&text("kept in step")).await.unwrap();

    assert_eq!(rig.sink.taken(), vec![("desktop".to_owned(), text("kept in step"))]);
    assert_eq!(rig.sink.origins(), vec![ClipOrigin::Synced]);
}

#[tokio::test(flavor = "multi_thread")]
async fn auto_clip_refused_when_receiver_does_not_sync() {
    let rig = Rig::new().await;
    rig.sender_syncs();

    let sent = rig.send_auto(&text("one sided")).await;

    assert!(matches!(sent, Err(Error::ClipNotAccepted)), "{sent:?}");
    assert_eq!(rig.sink.taken(), vec![]);
}

#[tokio::test(flavor = "multi_thread")]
async fn auto_clip_refused_when_accept_off() {
    let rig = Rig::new().await;
    rig.sender_syncs();
    rig.receiver_syncs();

    // Turning the clipboard of the device away turns keeping in step with it off too.
    rig.receiver.link.set_clip_accept(&rig.sender.id(), false).unwrap();
    let sent = rig.send_auto(&text("turned away")).await;

    assert!(!rig.receiver.link.clip_sync(&rig.sender.id()).unwrap());
    assert!(matches!(sent, Err(Error::ClipNotAccepted)), "{sent:?}");
    assert_eq!(rig.sink.taken(), vec![]);
}

#[tokio::test(flavor = "multi_thread")]
async fn send_clip_auto_without_local_sync_does_not_dial() {
    let rig = Rig::new().await;
    rig.receiver_syncs();
    let receiver = rig.receiver.id();
    // With the receiver gone, a dial would take longer than the wait below.
    rig.receiver.link.shutdown().await;

    let sent = timeout(
        Duration::from_millis(900),
        rig.sender.link.send_clip_auto(&receiver, &text("not here")),
    )
    .await;

    assert!(matches!(sent, Ok(Err(Error::ClipSyncOff))), "{sent:?}");
    assert_eq!(rig.sink.taken(), vec![]);
}

#[tokio::test(flavor = "multi_thread")]
async fn sync_off_mid_transfer_drops_it() {
    let rig = Rig::new().await;
    rig.sender_syncs();
    rig.receiver_syncs();
    *crate::link::ctx::lock(&rig.sink.delay) = Duration::from_millis(600);
    let node = rig.sender.id();
    let clip = text("dropped");
    let send = rig.send_auto(&clip);
    let turn_off = async {
        wait_until("the sink was not called", || rig.sink.began.load(Ordering::SeqCst) == 1).await;
        rig.receiver.link.set_clip_sync(&node, false).unwrap();
    };

    let (sent, ()) = tokio::join!(send, turn_off);

    assert!(matches!(sent, Err(Error::ClipNotAccepted)), "{sent:?}");
    assert_eq!(rig.sink.taken(), vec![]);
    // The clipboard is still taken when the user sends it.
    assert!(rig.receiver.link.clip_accept(&node).unwrap());
}

#[tokio::test(flavor = "multi_thread")]
async fn manual_clip_needs_only_accept() {
    let rig = Rig::new().await;

    rig.send(&text("by hand")).await.unwrap();

    assert_eq!(rig.sink.taken(), vec![("desktop".to_owned(), text("by hand"))]);
    assert_eq!(rig.sink.origins(), vec![ClipOrigin::Sent { concealed: false }]);
}

#[tokio::test(flavor = "multi_thread")]
async fn concealed_manual_clip_arrives_marked() {
    let rig = Rig::new().await;

    timeout(
        Duration::from_secs(20),
        rig.sender
            .link
            .send_clip_concealed(&rig.receiver.id(), &text("hunter2")),
    )
    .await
    .expect("the send did not end")
    .unwrap();

    assert_eq!(rig.sink.taken(), vec![("desktop".to_owned(), text("hunter2"))]);
    assert_eq!(rig.sink.origins(), vec![ClipOrigin::Sent { concealed: true }]);
    assert!(rig.sink.origins()[0].is_concealed());
}

#[tokio::test(flavor = "multi_thread")]
async fn concealed_and_auto_clips_to_a_device_that_cannot_take_them_need_an_update() {
    let rig = Rig::with(|config| config.without_clip = true).await;
    rig.sender_syncs();

    let concealed = rig
        .sender
        .link
        .send_clip_concealed(&rig.receiver.id(), &text("secret"))
        .await;
    let auto = rig.send_auto(&text("by itself")).await;

    assert!(matches!(concealed, Err(Error::NeedsUpdate)), "{concealed:?}");
    assert!(matches!(auto, Err(Error::NeedsUpdate)), "{auto:?}");
    assert_eq!(rig.sink.taken(), vec![]);
}

#[tokio::test(flavor = "multi_thread")]
async fn turning_sync_on_accepts_and_the_choice_is_read_for_paired_devices_only() {
    let rig = Rig::new().await;
    let stranger = Node::start("stranger").await;
    let node = rig.sender.id();
    rig.receiver.link.set_clip_accept(&node, false).unwrap();

    rig.receiver.link.set_clip_sync(&node, true).unwrap();

    assert!(rig.receiver.link.clip_accept(&node).unwrap());
    assert!(rig.receiver.link.clip_sync(&node).unwrap());
    assert!(matches!(
        rig.receiver.link.clip_sync(&stranger.id()),
        Err(Error::UnknownDevice)
    ));
    assert!(matches!(
        rig.receiver.link.set_clip_sync(&stranger.id(), true),
        Err(Error::UnknownDevice)
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn sync_targets_lists_paired_synced_devices() {
    let rig = Rig::new().await;
    let third = Node::start("tablet").await;
    rig.receiver.pair_with(&third).await;
    assert_eq!(rig.receiver.link.clip_sync_targets().unwrap(), vec![]);

    rig.receiver_syncs();
    assert_eq!(rig.receiver.link.clip_sync_targets().unwrap(), vec![rig.sender.id()]);

    rig.receiver.link.set_clip_sync(&third.id(), true).unwrap();
    let mut both = rig.receiver.link.clip_sync_targets().unwrap();
    both.sort();
    let mut expected = vec![rig.sender.id(), third.id()];
    expected.sort();
    assert_eq!(both, expected);

    rig.receiver.link.set_clip_sync(&rig.sender.id(), false).unwrap();
    assert_eq!(rig.receiver.link.clip_sync_targets().unwrap(), vec![third.id()]);

    rig.receiver.link.shutdown().await;
    assert!(matches!(rig.receiver.link.clip_sync_targets(), Err(Error::Closed)));
}

#[tokio::test(flavor = "multi_thread")]
async fn unpair_forgets_sync() {
    let rig = Rig::new().await;
    let file = rig.receiver.dir.path().join(CLIP_FILE_NAME);
    rig.receiver_syncs();
    assert!(
        fs::read_to_string(&file)
            .unwrap()
            .contains(&rig.sender.id().to_string())
    );

    rig.receiver.link.unpair(&rig.sender.id()).unwrap();

    assert_eq!(rig.receiver.link.clip_sync_targets().unwrap(), vec![]);
    rig.receiver.pair_with(&rig.sender).await;
    assert!(!rig.receiver.link.clip_sync(&rig.sender.id()).unwrap());
    assert_eq!(rig.receiver.link.clip_sync_targets().unwrap(), vec![]);
}
