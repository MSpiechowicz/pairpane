//! What a plugin may say about itself: the rules for `describe` and what is done to texts that break them.

use std::sync::atomic::Ordering;
use std::time::Duration;

use crate::{Host, Limits, LoadError, SortKind};

use super::{Desc, ECHO, load, load_describe, load_with};

fn with(change: impl FnOnce(&mut Desc)) -> Desc {
    let mut desc = Desc::default();
    change(&mut desc);
    desc
}

fn refused(desc: &Desc) -> Option<LoadError> {
    load_with(desc, ECHO, &super::quick()).err()
}

#[test]
fn ids_follow_the_pattern() {
    for id in ["a", "0", "word-count", "a-b-c", &"x".repeat(32)] {
        assert_eq!(refused(&with(|d| d.id = id.into())), None, "{id} is valid");
    }

    for id in ["", "-a", "A", "a b", "a_b", "a.b", "é", &"x".repeat(33)] {
        assert_eq!(
            refused(&with(|d| d.id = id.into())),
            Some(LoadError::BadDescription),
            "{id} is not"
        );
    }
}

#[test]
fn names_labels_and_versions_have_their_lengths() {
    let long_name = "n".repeat(65);
    let long_label = "l".repeat(25);
    let long_version = "v".repeat(33);

    assert_eq!(refused(&with(|d| d.name = "n".repeat(64))), None);
    assert_eq!(refused(&with(|d| d.label = "l".repeat(24))), None);
    assert_eq!(refused(&with(|d| d.version = "v".repeat(32))), None);
    assert_eq!(refused(&with(|d| d.version = String::new())), None);

    for (case, desc) in [
        with(|d| d.name = String::new()),
        with(|d| d.name = "  ".into()),
        with(|d| d.name = long_name.clone()),
        with(|d| d.label = String::new()),
        with(|d| d.label = "   ".into()),
        with(|d| d.label = long_label.clone()),
        with(|d| d.version = long_version.clone()),
    ]
    .iter()
    .enumerate()
    {
        assert_eq!(refused(desc), Some(LoadError::BadDescription), "case {case}");
    }
}

#[test]
fn lengths_count_characters_not_bytes() {
    assert_eq!(refused(&with(|d| d.label = "é".repeat(24))), None);
    assert_eq!(
        refused(&with(|d| d.label = "é".repeat(25))),
        Some(LoadError::BadDescription)
    );
}

#[test]
fn how_much_of_a_file_it_reads_is_limited() {
    assert_eq!(refused(&with(|d| d.head_bytes = 64 * 1024 * 1024)), None);
    assert_eq!(
        refused(&with(|d| d.head_bytes = 64 * 1024 * 1024 + 1)),
        Some(LoadError::BadDescription)
    );
    assert_eq!(
        refused(&with(|d| d.head_bytes = u32::MAX)),
        Some(LoadError::BadDescription)
    );
}

#[test]
fn the_width_is_clamped() {
    for (asked, shown) in [
        (0, 40),
        (39, 40),
        (40, 40),
        (150, 150),
        (320, 320),
        (321, 320),
        (u16::MAX, 320),
    ] {
        let plugin = load(&with(|d| d.width = asked), ECHO);

        assert_eq!(plugin.info().width, shown);
    }
}

#[test]
fn the_sort_kind_is_what_it_said() {
    for (code, kind) in [(0, SortKind::None), (1, SortKind::Number), (2, SortKind::Text)] {
        assert_eq!(load(&with(|d| d.sort = code), ECHO).info().sort, kind);
    }
}

#[test]
fn controls_invisible_characters_and_direction_overrides_are_replaced() {
    let plugin = load(
        &with(|d| {
            d.name = "a\u{0}b\u{7}c\u{7f}d\u{202e}e\u{2066}f\u{2069}g".into();
            d.version = "1\u{202a}".into();
            d.label = "x\ny\u{85}z\u{200b}w\u{feff}v\u{e0041}".into();
        }),
        ECHO,
    );
    let info = plugin.info();

    assert_eq!(info.name, "a\u{fffd}b\u{fffd}c\u{fffd}d\u{fffd}e\u{fffd}f\u{fffd}g");
    assert_eq!(info.label, "x\u{fffd}y\u{fffd}z\u{fffd}w\u{fffd}v\u{fffd}");
    assert_eq!(info.version, "1\u{fffd}");
}

#[test]
fn ordinary_text_passes_untouched() {
    let plugin = load(&with(|d| d.name = "Zażółć gęślą — 日本語 🙂".into()), ECHO);

    assert_eq!(plugin.info().name, "Zażółć gęślą — 日本語 🙂");
}

#[test]
fn a_describe_that_never_ends_is_stopped() {
    let limits = Limits {
        describe_time: Duration::from_millis(100),
        ..Limits::default()
    };

    let outcome = load_describe(
        "(func (export \"describe\") (result i32) (loop $l (br $l)) (i32.const 0))",
        &limits,
    );

    assert_eq!(outcome.err(), Some(LoadError::TimedOut));
}

#[test]
fn a_cancel_stops_a_describe_that_never_ends() {
    let component = crate::testing::component(&crate::testing::module(
        "(func (export \"describe\") (result i32) (loop $l (br $l)) (i32.const 0))",
        ECHO,
    ));
    let cancel = super::not_cancelled();
    let host = Host::new().expect("the engine starts");

    let outcome = std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(50));
            cancel.store(true, Ordering::Relaxed);
        });
        host.load_until(&component, &Limits::default(), &cancel)
    });

    // Stopped by the cancel, long before the second the describe is allowed.
    assert_eq!(outcome.err(), Some(LoadError::Failed));
}

#[test]
fn a_describe_that_traps_failed() {
    let outcome = load_describe(
        "(func (export \"describe\") (result i32) unreachable)",
        &Limits::default(),
    );

    assert_eq!(outcome.err(), Some(LoadError::Failed));
}

#[test]
fn a_describe_that_wants_too_much_memory_is_stopped() {
    let limits = Limits {
        work_memory: 1024 * 1024,
        ..Limits::default()
    };

    let outcome = load_describe(
        "(func (export \"describe\") (result i32) (if (i32.eq (memory.grow (i32.const 100)) (i32.const -1)) (then unreachable)) (i32.const 0))",
        &limits,
    );

    assert_eq!(outcome.err(), Some(LoadError::OutOfMemory));
}
