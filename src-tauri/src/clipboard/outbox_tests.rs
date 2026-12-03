//! Tests of the outbox: a lane for each device, the newest change wins, and a failure holds the lane for as long as it
//! means. The network is a transport that records what is sent and answers as the test says.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use pairpane_link::{ClipContent, Error, NodeId};
use tauri::async_runtime::block_on;
use tokio::sync::Notify;

use super::outbox::{Delays, Outbox, Sending, Transport};

const LAPTOP: &str = "5866666666666666666666666666666666666666666666666666666666666666";
const TABLET: &str = "0100000000000000000000000000000000000000000000000000000000000000";

/// A network that records what it is asked to send, and answers with what was set (an answer each; `Ok` when none is
/// left). The first send to a device waits for [`Net::release`] when [`Net::blocking`] is used.
#[derive(Default)]
struct Net {
    sent: Mutex<Vec<(NodeId, String)>>,
    answers: Mutex<VecDeque<Result<(), Error>>>,
    gate: Option<Notify>,
}

impl Net {
    fn blocking() -> Arc<Self> {
        Arc::new(Self {
            gate: Some(Notify::new()),
            ..Self::default()
        })
    }

    fn answering(answers: impl IntoIterator<Item = Result<(), Error>>) -> Arc<Self> {
        Arc::new(Self {
            answers: Mutex::new(answers.into_iter().collect()),
            ..Self::default()
        })
    }

    fn release(&self) {
        if let Some(gate) = &self.gate {
            gate.notify_one();
        }
    }

    fn sent(&self) -> Vec<(NodeId, String)> {
        self.sent.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn sent_to(&self, node: NodeId) -> Vec<String> {
        self.sent()
            .into_iter()
            .filter(|(to, _)| *to == node)
            .map(|(_, text)| text)
            .collect()
    }
}

impl Transport for Net {
    fn send(&self, node: NodeId, content: Arc<ClipContent>) -> Sending<'_> {
        Box::pin(async move {
            let ClipContent::Text(text) = &*content else {
                panic!("the tests send text");
            };
            let first = {
                let mut sent = self.sent.lock().unwrap_or_else(PoisonError::into_inner);
                sent.push((node, text.clone()));

                sent.len() == 1
            };
            if let (true, Some(gate)) = (first, &self.gate) {
                gate.notified().await;
            }

            self.answers
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .pop_front()
                .unwrap_or(Ok(()))
        })
    }
}

fn node(text: &str) -> NodeId {
    text.parse().expect("a node id")
}

fn text(text: &str) -> Arc<ClipContent> {
    Arc::new(ClipContent::Text(text.to_owned()))
}

fn quick() -> Delays {
    Delays {
        busy: Duration::from_millis(30),
        unreachable: Duration::from_millis(200),
        refused: Duration::from_secs(600),
    }
}

/// Waits (a few seconds at the most) until `done` is true.
async fn until(done: impl Fn() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end {
        if done() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    false
}

/// Time for what should not happen to have happened.
async fn settle() {
    tokio::time::sleep(Duration::from_millis(120)).await;
}

/// An outbox over a network, and the laptop it sends to.
struct Stand {
    net: Arc<Net>,
    outbox: Arc<Outbox>,
    via: Arc<dyn Transport>,
    laptop: NodeId,
}

impl Stand {
    fn on(net: Arc<Net>) -> Self {
        Self {
            outbox: Arc::new(Outbox::with_delays(quick())),
            via: net.clone(),
            net,
            laptop: node(LAPTOP),
        }
    }

    fn offer(&self, to: NodeId, what: &str) {
        self.outbox.offer(&self.via, to, text(what));
    }

    fn offer_laptop(&self, what: &str) {
        self.offer(self.laptop, what);
    }

    /// Waits until `count` clipboards were sent in all.
    async fn sent_in_all(&self, count: usize) {
        assert!(until(|| self.net.sent().len() == count).await, "{count} sent");
    }

    /// The first clipboard is sent and its answer taken, and the lane has had time to act on it.
    async fn first_answered(&self) {
        self.offer_laptop("one");
        self.sent_in_all(1).await;
        settle().await;
    }
}

#[test]
fn latest_wins_per_device() {
    let stand = Stand::on(Net::blocking());
    let tablet = node(TABLET);

    block_on(async {
        stand.offer_laptop("one");
        stand.sent_in_all(1).await;
        // The laptop is busy with it: these wait behind it, and only the newest is kept. The tablet is not held up.
        stand.offer_laptop("two");
        stand.offer_laptop("three");
        stand.offer(tablet, "for the tablet");
        assert!(
            until(|| stand.net.sent_to(tablet).len() == 1).await,
            "another device is not waiting for it"
        );

        stand.net.release();
        assert!(until(|| stand.net.sent_to(stand.laptop).len() == 2).await);
        settle().await;
    });

    assert_eq!(stand.net.sent_to(stand.laptop), ["one", "three"]);
    assert_eq!(stand.net.sent_to(tablet), ["for the tablet"]);
}

#[test]
fn needs_update_suspends() {
    let stand = Stand::on(Net::answering([Err(Error::NeedsUpdate)]));

    block_on(async {
        stand.first_answered().await;

        stand.offer_laptop("two");
        settle().await;
        // The user changing the choice does not help: the other Pairpane has to be updated.
        stand.outbox.reset(&stand.laptop);
        stand.offer_laptop("three");
        settle().await;
    });
    assert_eq!(stand.net.sent_to(stand.laptop), ["one"]);

    // A link that starts again tries it once more.
    stand.outbox.reset_all();
    block_on(async {
        stand.offer_laptop("four");
        stand.sent_in_all(2).await;
    });
}

#[test]
fn a_device_that_does_not_take_it_is_held_until_the_choice_changes() {
    let stand = Stand::on(Net::answering([Err(Error::ClipNotAccepted)]));

    block_on(async {
        stand.first_answered().await;
        stand.offer_laptop("two");
        settle().await;
        assert_eq!(stand.net.sent().len(), 1, "held back");

        stand.outbox.reset(&stand.laptop);
        stand.offer_laptop("three");
        stand.sent_in_all(2).await;
    });
}

#[test]
fn unreachable_backs_off() {
    let stand = Stand::on(Net::answering([Err(Error::Unreachable("elsewhere".to_owned()))]));

    block_on(async {
        stand.first_answered().await;
        stand.offer_laptop("too soon");
        settle().await;
        assert_eq!(stand.net.sent().len(), 1);

        tokio::time::sleep(Duration::from_millis(150)).await;
        stand.offer_laptop("after the wait");
        stand.sent_in_all(2).await;
    });
    assert_eq!(stand.net.sent_to(stand.laptop), ["one", "after the wait"]);
}

#[test]
fn a_busy_device_is_tried_once_more_with_the_newest() {
    let stand = Stand::on(Net::answering([Err(Error::Busy), Err(Error::Busy)]));

    block_on(async {
        stand.offer_laptop("one");
        stand.sent_in_all(1).await;
        stand.offer_laptop("newer");

        stand.sent_in_all(2).await;
        settle().await;
    });

    // The second try was busy again: not a third.
    assert_eq!(stand.net.sent_to(stand.laptop), ["one", "newer"]);
}

#[test]
fn sync_off_drops_queued() {
    let net = Net::blocking();
    net.answers
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push_back(Err(Error::ClipSyncOff));
    let stand = Stand::on(net);

    block_on(async {
        stand.offer_laptop("one");
        stand.sent_in_all(1).await;
        stand.offer_laptop("waiting");

        // The choice was turned off while the first was in flight: it is told so, and what waited is dropped.
        stand.net.release();
        settle().await;
    });
    assert_eq!(stand.net.sent_to(stand.laptop), ["one"]);

    // Not held: a change after the choice was turned on again is sent.
    block_on(async {
        stand.offer_laptop("later");
        stand.sent_in_all(2).await;
    });
}
