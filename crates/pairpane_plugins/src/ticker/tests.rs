//! The epoch thread: not there until a call needs it, gone when the last owner is.

use std::sync::Arc;
use std::time::{Duration, Instant};

use wasmtime::{Config, Engine};

use super::Ticker;

fn ticker() -> Ticker {
    let mut config = Config::new();
    config.epoch_interruption(true);

    Ticker::new(Engine::new(&config).expect("the engine starts"))
}

#[test]
fn no_thread_is_started_until_a_call_begins() {
    let ticker = ticker();

    assert!(!ticker.inner.lock().started);

    let running = ticker.begin().expect("the thread starts");
    assert!(ticker.inner.lock().started);
    assert_eq!(ticker.inner.lock().in_flight, 1);

    drop(running);
    assert_eq!(ticker.inner.lock().in_flight, 0);
}

#[test]
fn calls_are_counted_and_the_thread_is_started_once() {
    let ticker = ticker();

    let first = ticker.begin().expect("the thread starts");
    let second = ticker.begin().expect("the thread is already running");
    assert_eq!(ticker.inner.lock().in_flight, 2);

    drop(first);
    drop(second);
    assert_eq!(ticker.inner.lock().in_flight, 0);
}

#[test]
fn the_thread_ends_with_the_last_owner() {
    let ticker = ticker();
    let watch = Arc::downgrade(&ticker.inner);
    drop(ticker.begin());

    drop(ticker);

    let give_up = Instant::now() + Duration::from_secs(10);
    while watch.upgrade().is_some() && Instant::now() < give_up {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(watch.upgrade().is_none(), "the epoch thread still holds the engine");
}
