//! Tests of the watch of the clipboard: what it sends, and above all what it does not (what was there when it started, a
//! secret, a clipboard that came from a device, a file), with a fake clipboard and a hub that records what is offered.

use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use pairpane_core::view::thumb::Picture;
use pairpane_link::{ClipContent, ClipOrigin, ClipSink, NodeId, Wanted};

use super::ask::Asks;
use super::backend::{Backend, Concealment, Failure};
use super::codec::encode_png;
use super::echo::Echo;
use super::fake::{Fake, Told};
use super::sink::AppSink;
use super::thread::{Open, Step, Watching};
use super::watch::{Hub, MAX_TEXT, Pace, Watch, Work};

mod asks;
mod care;
mod repair;

const LAPTOP: &str = "5866666666666666666666666666666666666666666666666666666666666666";

const EVERY: Duration = Duration::from_millis(10);

/// The devices that are kept in step with, and what was offered to them.
struct Devices {
    targets: Mutex<Option<Vec<NodeId>>>,
    offered: Mutex<Vec<ClipContent>>,
}

impl Hub for Devices {
    fn targets(&self) -> Option<Vec<NodeId>> {
        self.targets.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn names(&self, _targets: &[NodeId]) -> Vec<String> {
        vec!["Laptop".to_owned()]
    }

    fn offer(&self, _targets: &[NodeId], content: Arc<ClipContent>) {
        self.offered
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((*content).clone());
    }
}

/// The clipboard of a watch that is given the fake as it is, with no thread.
struct Held(Fake);

impl Open for Held {
    fn backend(&mut self) -> Result<&mut dyn Backend, Failure> {
        Ok(&mut self.0)
    }
}

struct Stand {
    fake: Fake,
    devices: Arc<Devices>,
    told: Arc<Told>,
    echo: Arc<Echo>,
    sink: AppSink,
    watch: Watch,
    open: Held,
    /// Counts up when the user chooses the devices anew.
    chosen: Arc<AtomicU64>,
}

impl Stand {
    /// A clipboard of a system that has a change number, holding `text`, with one device kept in step with.
    fn numbered(text: &str) -> Self {
        let fake = Fake::numbered();
        fake.state().text = Some(text.to_owned());

        Self::on(fake)
    }

    /// The same for a system that has none.
    fn unnumbered(text: &str) -> Self {
        Self::on(Fake::holding_text(text))
    }

    fn on(fake: Fake) -> Self {
        Self::reading_big_texts_every(fake, Duration::ZERO)
    }

    /// The same, with a text that is large read again only every `big_text_every`.
    fn reading_big_texts_every(fake: Fake, big_text_every: Duration) -> Self {
        let devices = Arc::new(Devices {
            targets: Mutex::new(Some(vec![LAPTOP.parse().expect("a node id")])),
            offered: Mutex::default(),
        });
        let told = Arc::new(Told::default());
        let sink = AppSink::new(
            fake.thread(),
            Arc::new(|_, _| Err(std::io::ErrorKind::Other.into())),
            told.clone(),
            Arc::new(AtomicBool::new(false)),
        );
        let echo = sink.echo();
        let pace = Pace {
            every: EVERY,
            ceiling: Duration::from_millis(100),
            picture_every: Duration::ZERO,
            big_text_every,
        };
        let chosen = Arc::new(AtomicU64::new(0));
        let watch = Watch::new(devices.clone(), Arc::new(Asks::inline(told.clone())), Arc::clone(&echo))
            .paced(pace)
            .rebased_by(Arc::clone(&chosen))
            // The picture is made a PNG right here, so a tick has done all its work when it ends.
            .working(Work::new(|task| task(), encode_png));

        Self {
            open: Held(fake.clone()),
            fake,
            devices,
            told,
            echo,
            sink,
            watch,
            chosen,
        }
    }

    fn tick(&mut self) -> Step {
        self.watch.tick(&mut self.open)
    }

    /// The first tick: what the clipboard holds is remembered.
    fn started(mut self) -> Self {
        assert_eq!(self.tick(), Step::Again(EVERY));
        assert_eq!(self.offered(), []);

        self
    }

    fn offered(&self) -> Vec<ClipContent> {
        self.devices
            .offered
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn texts(&self) -> Vec<String> {
        self.offered()
            .into_iter()
            .map(|content| match content {
                ClipContent::Text(text) => text,
                other => format!("{other:?}"),
            })
            .collect()
    }

    fn no_targets(&self) {
        *self.devices.targets.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

fn big_text() -> String {
    "x".repeat(usize::try_from(MAX_TEXT).expect("a size") + 1)
}

#[test]
fn clipboard_at_start_not_sent() {
    for mut stand in [Stand::numbered("old"), Stand::unnumbered("old")] {
        assert_eq!(stand.tick(), Step::Again(EVERY));
        assert_eq!(stand.tick(), Step::Again(EVERY));
        assert_eq!(stand.offered(), []);

        stand.fake.copy_text("new");
        stand.tick();
        assert_eq!(stand.texts(), ["new"]);
    }
}

#[test]
fn change_sent_once() {
    for mut stand in [Stand::numbered("old"), Stand::unnumbered("old")]
        .map(Stand::started)
        .map(Some)
    {
        let stand = stand.as_mut().expect("a stand");

        stand.fake.copy_text("a");
        stand.tick();
        stand.tick();
        assert_eq!(stand.texts(), ["a"]);

        // Copied again: the same content is not sent again; another is.
        stand.fake.copy_text("a");
        stand.tick();
        assert_eq!(stand.texts(), ["a"]);
        stand.fake.copy_text("b");
        stand.tick();
        assert_eq!(stand.texts(), ["a", "b"]);
    }
}

#[test]
fn formatted_text_and_pictures_are_sent() {
    let mut stand = Stand::numbered("old").started();

    {
        let mut state = stand.fake.state();
        state.text = Some("plain".to_owned());
        state.html = Some("<b>plain</b>".to_owned());
        state.token = state.token.map(|token| token + 1);
    }
    stand.tick();
    stand.fake.copy_image(Picture {
        width: 1,
        height: 1,
        rgba: vec![1, 2, 3, 255],
    });
    stand.tick();

    let offered = stand.offered();
    assert_eq!(
        offered[0],
        ClipContent::Html {
            html: "<b>plain</b>".to_owned(),
            alt: Some("plain".to_owned())
        }
    );
    assert!(matches!(&offered[1], ClipContent::Png(png) if png.starts_with(b"\x89PNG")));
}

#[test]
fn a_picture_on_a_system_with_no_number_is_found_by_its_hash() {
    let mut stand = Stand::on(Fake::default()).started();

    stand.fake.copy_image(Picture {
        width: 1,
        height: 1,
        rgba: vec![9, 9, 9, 255],
    });
    stand.tick();
    stand.tick();

    assert!(matches!(stand.offered().as_slice(), [ClipContent::Png(_)]));
    assert_eq!(
        stand.fake.state().image_keys,
        4,
        "asked at every look and once more after the read (it is the same picture), and never decoded to find it"
    );
    assert_eq!(
        stand.fake.state().decodes,
        1,
        "decoded once, for the change that was found"
    );
}

#[test]
fn unchanged_token_reads_nothing() {
    let mut stand = Stand::numbered("old").started();
    let before = {
        let state = stand.fake.state();
        (state.reads, state.concealment_checks)
    };

    for _ in 0..3 {
        stand.tick();
    }

    let state = stand.fake.state();
    assert_eq!((state.reads, state.concealment_checks), before);
    assert_eq!(state.probes, 4);
}

#[test]
fn concealed_never_read() {
    for mut stand in [Stand::numbered("old"), Stand::unnumbered("old")].map(Stand::started) {
        stand.fake.state().concealment = Concealment::Concealed;
        let reads = stand.fake.state().reads;

        stand.fake.copy_text("hunter2");
        stand.tick();
        stand.tick();

        assert_eq!(stand.offered(), []);
        assert_eq!(stand.fake.state().reads, reads, "not read for sync");
    }
}

#[test]
fn a_secret_is_asked_about_once_and_nothing_is_sent_when_it_goes_away() {
    let mut stand = Stand::numbered("old").started();
    stand.fake.state().concealment = Concealment::Concealed;
    stand.fake.copy_text("hunter2");
    stand.tick();
    let checks = stand.fake.state().concealment_checks;

    stand.tick();

    assert_eq!(
        stand.fake.state().concealment_checks,
        checks,
        "its number is remembered"
    );
}

#[test]
fn unknown_concealment_not_sent() {
    for mut stand in [Stand::numbered("old"), Stand::unnumbered("old")].map(Stand::started) {
        stand.fake.state().concealment = Concealment::Unknown;
        let reads = stand.fake.state().reads;

        stand.fake.copy_text("who knows");
        stand.tick();

        assert_eq!(stand.offered(), []);
        assert_eq!(stand.fake.state().reads, reads);
    }
}

#[test]
fn received_not_sent_back() {
    for numbered in [true, false] {
        let mut stand = if numbered {
            Stand::numbered("old")
        } else {
            Stand::unnumbered("old")
        }
        .started();
        let reads = stand.fake.state().reads;

        stand
            .sink
            .put(
                "Laptop",
                ClipContent::Text("from the laptop".to_owned()),
                ClipOrigin::Synced,
                &Wanted::until_given_up(),
            )
            .expect("written");
        stand.tick();
        stand.tick();
        assert_eq!(stand.offered(), [], "numbered: {numbered}");
        if numbered {
            assert_eq!(
                stand.fake.state().reads,
                reads,
                "found by its number, and not even read"
            );
        }

        // What the user copies next is sent.
        stand.fake.copy_text("mine");
        stand.tick();
        assert_eq!(stand.texts(), ["mine"], "numbered: {numbered}");
    }
}

#[test]
fn a_received_clipboard_that_the_user_copies_again_is_not_sent_either() {
    let mut stand = Stand::numbered("old").started();
    stand
        .sink
        .put(
            "Laptop",
            ClipContent::Text("from the laptop".to_owned()),
            ClipOrigin::Sent { concealed: false },
            &Wanted::until_given_up(),
        )
        .expect("written");
    stand.tick();

    stand.fake.copy_text("from the laptop");
    stand.tick();

    assert_eq!(stand.offered(), []);
    assert!(stand.echo.contains(super::echo::text("from the laptop")));
}

#[test]
fn files_not_synced() {
    let mut stand = Stand::numbered("old").started();

    stand.fake.copy_text("/home/me/a.txt");
    stand.fake.state().files = true;
    stand.tick();

    assert_eq!(stand.offered(), []);
}

#[test]
fn a_change_while_it_was_read_is_discarded_and_looked_at_again() {
    let mut stand = Stand::numbered("old").started();
    stand.fake.state().change_while_reading = true;
    stand.fake.copy_text("half");

    stand.tick();
    assert_eq!(stand.offered(), [], "the number moved: what was read is not trusted");

    stand.fake.state().change_while_reading = false;
    stand.tick();
    assert_eq!(stand.texts(), ["half"]);
}

#[test]
fn no_targets_stops() {
    let mut stand = Stand::numbered("old").started();
    stand.fake.copy_text(&big_text());
    stand.tick();
    let id = stand.told.asked()[0].id;
    let probes = stand.fake.state().probes;

    stand.no_targets();

    assert_eq!(stand.tick(), Step::Stop);
    assert_eq!(stand.fake.state().probes, probes, "the clipboard is not asked about");
    assert_eq!(stand.told.gone(), [id], "and a question about it is closed");

    // Started again, it only remembers what is there.
    *stand.devices.targets.lock().unwrap_or_else(PoisonError::into_inner) =
        Some(vec![LAPTOP.parse().expect("a node id")]);
    assert_eq!(stand.tick(), Step::Again(EVERY));
    assert_eq!(stand.offered(), []);
}

#[test]
fn no_devices_in_step_is_the_same_as_no_link() {
    let mut stand = Stand::numbered("old");
    *stand.devices.targets.lock().unwrap_or_else(PoisonError::into_inner) = Some(Vec::new());

    assert_eq!(stand.tick(), Step::Stop);
    assert_eq!(stand.fake.state().probes, 0);
}

#[test]
fn failures_back_off() {
    let mut stand = Stand::numbered("old").started();
    stand.fake.state().broken = Some(Failure::Failed);

    let waits: Vec<Step> = (0..7).map(|_| stand.tick()).collect();
    let ms = |millis| Step::Again(Duration::from_millis(millis));
    assert_eq!(waits, [ms(10), ms(20), ms(40), ms(80), ms(100), ms(100), ms(100)]);

    // A success starts over.
    stand.fake.state().broken = None;
    assert_eq!(stand.tick(), ms(10));
    stand.fake.state().broken = Some(Failure::Unavailable);
    assert_eq!(stand.tick(), ms(10));
    assert_eq!(stand.tick(), ms(20));
}

#[test]
fn a_clipboard_that_failed_to_be_read_is_read_again() {
    let mut stand = Stand::numbered("old").started();
    stand.fake.copy_text("later");
    stand.fake.state().broken = Some(Failure::TimedOut);
    stand.tick();

    stand.fake.state().broken = None;
    stand.tick();

    assert_eq!(stand.texts(), ["later"]);
}
