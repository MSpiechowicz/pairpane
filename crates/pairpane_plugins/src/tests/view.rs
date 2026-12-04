//! Asking a viewer for a view of a file: what it is handed, what comes back, and how a call that misbehaves is stopped.

use std::time::{Duration, Instant};

use crate::{Limits, Plugin, RunError, View};

use super::{VIEW, ViewerDesc, cancelled_soon, load_viewer_with, not_cancelled, viewer};

/// Far longer than any call here should take; a bound for "quickly", not a measurement.
const GENEROUS: Duration = Duration::from_secs(10);

const MIB: usize = 1024 * 1024;

/// Limits that keep the time tests short.
fn quick() -> Limits {
    Limits {
        view_time: Duration::from_millis(300),
        ..Limits::default()
    }
}

fn show(plugin: &Plugin, data: &[u8]) -> Result<Option<View>, RunError> {
    plugin.view("name", data, &not_cancelled())
}

/// A file that asks for a picture (`i`, or another key) of `width` by `height`.
fn picture(key: u8, width: u32, height: u32) -> Vec<u8> {
    let mut data = vec![key];
    data.extend(width.to_le_bytes());
    data.extend(height.to_le_bytes());
    data
}

/// A file that asks for a text of `length` letters.
fn letters(length: usize) -> Vec<u8> {
    let mut data = vec![b'L'];
    data.extend(u32::try_from(length).unwrap().to_le_bytes());
    data
}

fn text(text: &str) -> Option<View> {
    Some(View::Text(text.into()))
}

#[test]
fn a_text_is_shown_as_it_came() {
    let plugin = viewer(&quick());

    assert_eq!(
        show(&plugin, "tHello, wörld 🙂".as_bytes()).unwrap(),
        text("Hello, wörld 🙂")
    );
    assert_eq!(show(&plugin, b"t").unwrap(), text(""));
}

#[test]
fn the_text_of_a_viewer_is_not_cleaned() {
    let plugin = viewer(&quick());
    let shown = "a\0b\u{1b}c\u{202e}d\u{200b}e\u{fffd}f\r\n\tg";

    assert_eq!(show(&plugin, format!("t{shown}").as_bytes()).unwrap(), text(shown));
}

#[test]
fn a_viewer_may_have_nothing_to_show() {
    let plugin = viewer(&quick());

    assert_eq!(show(&plugin, b"").unwrap(), None);
    assert_eq!(show(&plugin, b"n").unwrap(), None);
    assert_eq!(show(&plugin, b"?something else").unwrap(), None);
}

#[test]
fn a_picture_comes_with_its_size_and_pixels() {
    let plugin = viewer(&quick());

    assert_eq!(
        show(&plugin, &picture(b'i', 3, 2)).unwrap(),
        Some(View::Image {
            width: 3,
            height: 2,
            rgba: vec![127; 24]
        })
    );
}

#[test]
fn a_picture_with_a_side_of_zero_is_not_usable() {
    let plugin = viewer(&quick());

    assert_eq!(show(&plugin, b"z").unwrap_err(), RunError::BadPicture);
    assert_eq!(show(&plugin, &picture(b'i', 5, 0)).unwrap_err(), RunError::BadPicture);
    assert_eq!(show(&plugin, &picture(b'i', 0, 5)).unwrap_err(), RunError::BadPicture);
}

#[test]
fn a_picture_whose_pixels_do_not_fit_its_size_is_not_usable() {
    let plugin = viewer(&quick());

    assert_eq!(show(&plugin, &picture(b'b', 3, 2)).unwrap_err(), RunError::BadPicture);
    assert_eq!(RunError::BadPicture.to_string(), "the plugin's picture is not usable");
}

#[test]
fn a_picture_is_limited_in_each_side() {
    let plugin = viewer(&quick());

    assert!(show(&plugin, &picture(b'i', 16_384, 1)).unwrap().is_some());
    assert!(show(&plugin, &picture(b'i', 1, 16_384)).unwrap().is_some());
    assert_eq!(
        show(&plugin, &picture(b'i', 16_385, 1)).unwrap_err(),
        RunError::OutputTooBig
    );
    assert_eq!(
        show(&plugin, &picture(b'i', 1, 16_385)).unwrap_err(),
        RunError::OutputTooBig
    );
}

#[test]
fn a_picture_is_limited_in_pixels() {
    let plugin = viewer(&Limits {
        max_view_pixels: 100,
        ..quick()
    });

    assert!(show(&plugin, &picture(b'i', 10, 10)).unwrap().is_some());
    assert_eq!(
        show(&plugin, &picture(b'i', 11, 10)).unwrap_err(),
        RunError::OutputTooBig
    );
    assert_eq!(RunError::OutputTooBig.to_string(), "the plugin's view is too big");
}

#[test]
fn a_text_over_the_limit_is_refused_not_cut() {
    let plugin = viewer(&Limits {
        max_view_text: 1000,
        ..quick()
    });

    assert_eq!(
        show(&plugin, &letters(1000)).unwrap(),
        Some(View::Text("a".repeat(1000)))
    );
    assert_eq!(show(&plugin, &letters(1001)).unwrap_err(), RunError::OutputTooBig);
}

#[test]
fn the_default_limit_for_a_text_is_8_mib() {
    let plugin = viewer(&Limits::default());

    let View::Text(shown) = show(&plugin, &letters(8 * MIB)).unwrap().unwrap() else {
        panic!("a text");
    };

    assert_eq!(shown.len(), 8 * MIB);
    assert_eq!(
        show(&plugin, &letters(8 * MIB + 1)).unwrap_err(),
        RunError::OutputTooBig
    );
}

#[test]
fn a_text_far_over_the_limit_never_reaches_the_host() {
    // 66 MiB is more than a viewer may hand to the host (65 MiB), so the call fails before anything is copied.
    let plugin = viewer(&Limits::default());

    assert_eq!(show(&plugin, &letters(66 * MIB)).unwrap_err(), RunError::Failed);
}

#[test]
fn a_file_over_the_limit_is_refused_without_running_the_plugin() {
    let plugin = viewer(&Limits {
        max_view_input: 1024,
        ..quick()
    });
    let mut at_the_limit = vec![b't'; 1024];
    at_the_limit[1] = b'x';
    let mut over = vec![b'l'; 1025];
    over[1] = b'x';
    let started = Instant::now();

    assert!(show(&plugin, &at_the_limit).unwrap().is_some());
    // The plugin would never end on this file, so a quick answer shows it did not run.
    assert_eq!(show(&plugin, &over).unwrap_err(), RunError::InputTooBig);
    assert!(started.elapsed() < Duration::from_millis(250));
    assert_eq!(RunError::InputTooBig.to_string(), "the file is too big for the plugin");
}

#[test]
fn the_file_counts_in_the_memory_of_the_call() {
    let limits = Limits {
        view_memory: MIB,
        max_view_memory: 8 * MIB,
        ..quick()
    };
    let mut file = vec![b't'; 4 * MIB];
    file[1] = b'x';

    // The file plus 1 MiB is under the maximum, so a 4 MiB file fits.
    assert!(show(&viewer(&limits), &file).unwrap().is_some());
    // The same file when the maximum is 2 MiB does not.
    let small = Limits {
        max_view_memory: 2 * MIB,
        ..limits
    };
    assert_eq!(show(&viewer(&small), &file).unwrap_err(), RunError::OutOfMemory);
}

#[test]
fn what_the_plugin_builds_has_the_memory_after_the_file() {
    let plugin = viewer(&Limits {
        view_memory: MIB,
        ..quick()
    });

    assert!(show(&plugin, &letters(MIB / 2)).unwrap().is_some());
    assert_eq!(show(&plugin, &letters(2 * MIB)).unwrap_err(), RunError::OutOfMemory);
}

#[test]
fn a_plugin_that_grows_without_end_runs_out_of_memory() {
    assert_eq!(show(&viewer(&quick()), b"g").unwrap_err(), RunError::OutOfMemory);
}

#[test]
fn a_plugin_that_never_ends_times_out() {
    let plugin = viewer(&Limits {
        view_time: Duration::from_millis(100),
        ..quick()
    });
    let started = Instant::now();

    assert_eq!(show(&plugin, b"l").unwrap_err(), RunError::TimedOut);
    assert!(started.elapsed() < GENEROUS);
}

#[test]
fn a_view_that_is_cancelled_stops_at_once() {
    let plugin = viewer(&Limits {
        view_time: Duration::from_secs(60),
        ..quick()
    });
    let started = Instant::now();

    let outcome = cancelled_soon(|cancel| plugin.view("name", b"l", cancel));

    assert_eq!(outcome.unwrap_err(), RunError::Cancelled);
    assert!(started.elapsed() < GENEROUS);
}

#[test]
fn a_plugin_that_traps_fails_and_the_next_call_is_fine() {
    let plugin = viewer(&quick());

    let failure = show(&plugin, b"x").unwrap_err();

    assert_eq!(failure, RunError::Failed);
    assert_eq!(failure.to_string(), "the plugin failed");
    assert_eq!(show(&plugin, b"tok").unwrap(), text("ok"));
}

#[test]
fn the_plugin_gets_the_file_name_and_no_more() {
    // The fixture does not echo the name; what is shown is that a name of any kind is accepted.
    let plugin = viewer(&quick());

    assert_eq!(
        plugin.view("日本語 🙂.dat", b"tx", &not_cancelled()).unwrap(),
        text("x")
    );
}

#[test]
fn a_viewer_runs_at_the_same_time_from_several_threads() {
    let plugin = viewer(&quick());

    std::thread::scope(|scope| {
        for index in 0..4_u32 {
            let plugin = &plugin;
            scope.spawn(move || {
                for round in 0..5 {
                    let word = format!("t{index}-{round}");
                    assert_eq!(show(plugin, word.as_bytes()).unwrap(), text(&word[1..]));
                }
            });
        }
    });
}

/// One real picture of the largest size is the proof that the host may copy what a valid answer needs: 4096 by 4096
/// pixels is 64 MiB, which is more than the 4 MiB a column may hand over. The time is raised so that a slow debug build
/// on a slow machine does not time the plugin out.
#[test]
fn the_largest_picture_gets_through_and_one_pixel_more_does_not() {
    let plugin = load_viewer_with(
        &ViewerDesc::default(),
        VIEW,
        &Limits {
            view_time: Duration::from_secs(120),
            ..Limits::default()
        },
    )
    .unwrap();

    let Some(View::Image { width, height, rgba }) = show(&plugin, &picture(b'i', 4096, 4096)).unwrap() else {
        panic!("a picture");
    };
    assert_eq!((width, height, rgba.len()), (4096, 4096, 64 * MIB));
    assert!(rgba.iter().all(|&byte| byte == 127));
    drop(rgba);

    assert_eq!(
        show(&plugin, &picture(b'i', 4097, 4096)).unwrap_err(),
        RunError::OutputTooBig
    );
}
