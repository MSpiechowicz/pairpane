//! Tests of how a received clipboard is announced: in the window when it is in front, by a notification otherwise, and
//! never with the content.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use pairpane_core::model::{ClipEvent, ClipKind};
use tauri::ipc::{Channel, InvokeResponseBody};

use super::announce::{Announce, Announcer, ClipEvents, Surface};

/// A screen that is in front or not, and the notifications it was asked to show.
#[derive(Default)]
struct Screen {
    front: AtomicBool,
    shown: Mutex<Vec<(String, String)>>,
}

impl Surface for Screen {
    fn in_front(&self) -> bool {
        self.front.load(Ordering::SeqCst)
    }

    fn notify(&self, title: &str, body: &str) {
        self.shown
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((title.to_owned(), body.to_owned()));
    }
}

impl Screen {
    fn notifications(&self) -> Vec<(String, String)> {
        self.shown.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

/// A page that listens, and what it was told.
fn listening(events: &ClipEvents) -> Arc<Mutex<Vec<serde_json::Value>>> {
    let log = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&log);

    events.subscribe(Channel::new(move |body| {
        let InvokeResponseBody::Json(text) = body else {
            panic!("events are sent as JSON");
        };
        recorded
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(serde_json::from_str(&text).expect("JSON"));

        Ok(())
    }));

    log
}

fn announcer(screen: &Arc<Screen>) -> (Announcer, Arc<ClipEvents>) {
    let events = Arc::new(ClipEvents::default());

    (Announcer::new(Arc::clone(&events), screen.clone()), events)
}

#[test]
fn a_window_in_front_is_told_over_its_channel_and_no_notification_is_shown() {
    let screen = Arc::new(Screen::default());
    screen.front.store(true, Ordering::SeqCst);
    let (announcer, events) = announcer(&screen);
    let told = listening(&events);

    announcer.received("Laptop", ClipKind::RichText);

    assert_eq!(
        *told.lock().expect("not poisoned"),
        [serde_json::json!({ "kind": "received", "device": "Laptop", "content": "richText" })]
    );
    assert_eq!(screen.notifications(), []);
}

#[test]
fn a_window_that_is_not_in_front_gets_a_notification_and_no_event() {
    let screen = Arc::new(Screen::default());
    let (announcer, events) = announcer(&screen);
    let told = listening(&events);

    announcer.received("Laptop", ClipKind::Text);

    assert_eq!(
        screen.notifications(),
        [("Clipboard received from Laptop".to_owned(), "Text".to_owned())]
    );
    assert!(told.lock().expect("not poisoned").is_empty());
}

#[test]
fn a_window_in_front_that_nobody_listens_in_gets_a_notification_instead() {
    let screen = Arc::new(Screen::default());
    screen.front.store(true, Ordering::SeqCst);
    let (announcer, _events) = announcer(&screen);

    announcer.received("Laptop", ClipKind::Image);

    assert_eq!(
        screen.notifications(),
        [("Clipboard received from Laptop".to_owned(), "Picture".to_owned())]
    );
}

#[test]
fn a_page_that_went_away_gets_a_notification_instead() {
    let screen = Arc::new(Screen::default());
    screen.front.store(true, Ordering::SeqCst);
    let (announcer, events) = announcer(&screen);
    events.subscribe(Channel::<ClipEvent>::new(|_| {
        Err(tauri::Error::Io(std::io::Error::other("gone")))
    }));

    announcer.received("Laptop", ClipKind::Text);

    assert_eq!(screen.notifications().len(), 1);
}

#[test]
fn the_latest_channel_is_the_one_that_is_told() {
    let screen = Arc::new(Screen::default());
    screen.front.store(true, Ordering::SeqCst);
    let (announcer, events) = announcer(&screen);
    let old = listening(&events);
    let new = listening(&events);

    announcer.received("Laptop", ClipKind::Text);

    assert_eq!(
        (old.lock().expect("lock").len(), new.lock().expect("lock").len()),
        (0, 1)
    );
}
