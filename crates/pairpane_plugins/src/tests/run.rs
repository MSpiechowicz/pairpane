//! Asking a plugin for a value: what it is handed, what comes back, and how a call that misbehaves is stopped.

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use crate::{Cell, Host, Limits, RunError, SortKey};

use super::{Desc, ECHO, GROW, HEADLEN, KEYS, LONG, LOOP, TRAP, load, load_with, not_cancelled, plugin_bytes};

/// Far longer than any call here should take; a bound for "quickly", not a measurement.
const GENEROUS: Duration = Duration::from_secs(10);

fn echo(head_bytes: u32) -> crate::Plugin {
    load(
        &Desc {
            head_bytes,
            ..Desc::default()
        },
        ECHO,
    )
}

fn value(plugin: &crate::Plugin, name: &str, size: u64, head: &[u8]) -> Result<Option<Cell>, RunError> {
    plugin.value(name, size, head, &not_cancelled())
}

fn text(text: &str, number: f64) -> Cell {
    Cell {
        text: text.into(),
        sort: Some(SortKey::Number(number)),
    }
}

#[test]
fn the_plugin_gets_the_name_and_the_full_size() {
    let plugin = echo(0);

    assert_eq!(
        value(&plugin, "report.pdf", 1234, b"").unwrap(),
        Some(text("report.pdf", 1234.0))
    );
    assert_eq!(
        value(&plugin, "日本語.txt", u64::MAX, b"").unwrap().unwrap().text,
        "日本語.txt"
    );
}

#[test]
fn the_plugin_may_have_nothing_to_show() {
    assert_eq!(value(&echo(0), "empty", 0, b"").unwrap(), None);
}

#[test]
fn the_plugin_gets_the_head_it_declared_and_no_more() {
    let plugin = echo(4);

    assert_eq!(value(&plugin, "a", 99, b"abcdef").unwrap(), Some(text("abcd", 99.0)));
    assert_eq!(value(&plugin, "a", 99, b"ab").unwrap(), Some(text("ab", 99.0)));
    assert_eq!(value(&echo(0), "name", 99, b"abcdef").unwrap().unwrap().text, "name");
}

#[test]
fn a_head_bigger_than_the_work_memory_is_accepted_up_to_the_maximum() {
    let limits = Limits {
        work_memory: 1024 * 1024,
        max_memory: 8 * 1024 * 1024,
        ..super::quick()
    };
    let plugin = load_with(
        &Desc {
            head_bytes: 8 * 1024 * 1024,
            ..Desc::default()
        },
        HEADLEN,
        &limits,
    )
    .unwrap();
    let head = vec![7_u8; 4 * 1024 * 1024];

    let cell = value(&plugin, "big", 1, &head).unwrap().unwrap();

    assert_eq!(cell.sort, Some(SortKey::Number(f64::from(4 * 1024 * 1024))));
}

#[test]
fn a_head_over_the_maximum_memory_is_refused() {
    let limits = Limits {
        work_memory: 1024 * 1024,
        max_memory: 2 * 1024 * 1024,
        ..super::quick()
    };
    let plugin = load_with(
        &Desc {
            head_bytes: 8 * 1024 * 1024,
            ..Desc::default()
        },
        HEADLEN,
        &limits,
    )
    .unwrap();

    assert_eq!(
        value(&plugin, "big", 1, &vec![7_u8; 4 * 1024 * 1024]).unwrap_err(),
        RunError::OutOfMemory
    );
}

#[test]
fn a_plugin_that_never_ends_times_out() {
    let plugin = load_with(
        &Desc::default(),
        LOOP,
        &Limits {
            value_time: Duration::from_millis(100),
            ..super::quick()
        },
    )
    .unwrap();
    let started = Instant::now();

    assert_eq!(value(&plugin, "a", 1, b"").unwrap_err(), RunError::TimedOut);
    assert!(started.elapsed() < GENEROUS);
}

#[test]
fn a_call_that_is_cancelled_stops_at_once() {
    let limits = Limits {
        value_time: Duration::from_secs(60),
        ..super::quick()
    };
    let plugin = load_with(&Desc::default(), LOOP, &limits).unwrap();
    let cancel = not_cancelled();
    let started = Instant::now();

    let outcome = std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(50));
            cancel.store(true, Ordering::Relaxed);
        });
        plugin.value("a", 1, b"", &cancel)
    });

    assert_eq!(outcome.unwrap_err(), RunError::Cancelled);
    assert!(started.elapsed() < GENEROUS);
}

#[test]
fn a_plugin_that_grows_without_end_runs_out_of_memory() {
    let plugin = load(&Desc::default(), GROW);

    assert_eq!(value(&plugin, "a", 1, b"").unwrap_err(), RunError::OutOfMemory);
}

#[test]
fn a_value_over_the_limit_is_refused_not_cut() {
    let plugin = load(&Desc::default(), LONG);

    assert_eq!(value(&plugin, "a", 257, b"").unwrap_err(), RunError::TooLong);
    assert_eq!(value(&plugin, "a", 1024 * 1024, b"").unwrap_err(), RunError::TooLong);
    assert_eq!(value(&plugin, "a", 256, b"").unwrap().unwrap().text.len(), 256);
}

#[test]
fn a_value_far_over_the_limit_never_reaches_the_host() {
    let plugin = load(&Desc::default(), LONG);

    assert_eq!(value(&plugin, "a", 8 * 1024 * 1024, b"").unwrap_err(), RunError::Failed);
}

#[test]
fn a_plugin_that_traps_fails_and_the_next_call_is_fine() {
    let plugin = load(
        &Desc {
            sort: 0,
            ..Desc::default()
        },
        TRAP,
    );

    let failure = value(&plugin, "secret-name", 13, b"").unwrap_err();

    assert_eq!(failure, RunError::Failed);
    assert_eq!(failure.to_string(), "the plugin failed");
    assert_eq!(value(&plugin, "a", 1, b"").unwrap().unwrap().text, "ok");
}

#[test]
fn endless_recursion_ends_in_a_failure() {
    let plugin = load(
        &Desc {
            sort: 0,
            ..Desc::default()
        },
        TRAP,
    );

    assert_eq!(value(&plugin, "a", 14, b"").unwrap_err(), RunError::Failed);
}

#[test]
fn texts_the_plugin_returns_are_cleaned() {
    let plugin = echo(16);

    let cell = value(&plugin, "a", 1, b"a\0b\x1b\xe2\x80\xaez").unwrap().unwrap();

    assert_eq!(cell.text, "a\u{fffd}b\u{fffd}\u{fffd}z");
}

#[test]
fn a_sort_key_that_does_not_match_the_kind_is_dropped() {
    let number_in_text_column = load(
        &Desc {
            sort: 2,
            ..Desc::default()
        },
        ECHO,
    );
    let number_in_none_column = load(
        &Desc {
            sort: 0,
            ..Desc::default()
        },
        ECHO,
    );

    assert_eq!(value(&number_in_text_column, "a", 1, b"").unwrap().unwrap().sort, None);
    assert_eq!(value(&number_in_none_column, "a", 1, b"").unwrap().unwrap().sort, None);
}

#[test]
fn only_a_usable_sort_key_is_kept() {
    let numbers = load(&Desc::default(), KEYS);
    let texts = load(
        &Desc {
            sort: 2,
            ..Desc::default()
        },
        KEYS,
    );

    assert_eq!(value(&numbers, "a", 1, b"").unwrap().unwrap().sort, None, "NaN");
    assert_eq!(value(&numbers, "a", 2, b"").unwrap().unwrap().sort, None, "infinity");
    assert_eq!(
        value(&numbers, "a", 3, b"").unwrap().unwrap().sort,
        Some(SortKey::Number(5.0))
    );
    assert_eq!(
        value(&texts, "a", 4, b"").unwrap().unwrap().sort,
        None,
        "a text over the limit"
    );
    assert_eq!(
        value(&texts, "a", 5, b"").unwrap().unwrap().sort,
        Some(SortKey::Text("abc".into()))
    );
    assert_eq!(
        value(&texts, "a", 3, b"").unwrap().unwrap().text,
        "k",
        "the value itself is still shown"
    );
}

#[test]
fn calls_run_at_the_same_time_from_several_threads() {
    let plugin = echo(0);

    std::thread::scope(|scope| {
        for index in 0..4_u64 {
            let plugin = &plugin;
            scope.spawn(move || {
                for round in 0..5 {
                    let cell = value(plugin, "n", index * 10 + round + 1, b"").unwrap().unwrap();
                    assert_eq!(cell.sort, Some(SortKey::Number((index * 10 + round + 1) as f64)));
                }
            });
        }
    });
}

#[test]
fn a_loaded_plugin_outlives_its_host() {
    let host = Host::new().unwrap();
    let plugin = host
        .load(
            &plugin_bytes(
                &Desc {
                    head_bytes: 0,
                    ..Desc::default()
                },
                ECHO,
            ),
            &super::quick(),
        )
        .unwrap();
    drop(host);

    assert_eq!(value(&plugin, "name", 3, b"").unwrap().unwrap().text, "name");
}
