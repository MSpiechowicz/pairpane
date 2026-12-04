//! The choice of a viewer plugin and the one call that runs it: what is refused and how, that the engine is never made to
//! refuse, and what a view of each answer comes to. The plugins are real components (`pairpane_plugins::testing`); the one
//! that views is chosen by the first byte of the file (see `tests/fixtures/view.wat` there).

use std::io::{self, ErrorKind};
use std::sync::atomic::Ordering;
use std::thread;
use std::time::{Duration, Instant};

use pairpane_core::model::{IpcErrorCode, PluginRef};
use pairpane_core::view::{ViewFile, is_refusal};
use pairpane_plugins::MAX_VIEW_INPUT;
use pairpane_plugins::testing::{VIEW, ViewerDesc, viewer_bytes};

use super::tests::{Rig, echo, fill, shown};
use super::viewer::{VIEW_THREADS, Viewed, view_file};
use super::*;

/// The bytes of a test viewer plugin `id` that shows the files that end in one of `extensions`.
pub(in crate::commands) fn viewer(id: &str, extensions: &[&str]) -> Vec<u8> {
    viewer_bytes(
        &ViewerDesc {
            id: id.to_owned(),
            extensions: extensions.iter().map(|extension| (*extension).to_owned()).collect(),
            ..ViewerDesc::default()
        },
        VIEW,
    )
}

/// A rig with the viewer `view` of the files that end in `.dat` turned on.
pub(in crate::commands) fn rig_with_viewer() -> (Rig, PluginRef) {
    let rig = Rig::new();
    rig.put("view.wasm", &viewer("view", &["dat"]));
    let plugin = rig.turn_on("view");

    (rig, plugin)
}

/// What the viewer makes of a file that is a picture of `width` by `height` pixels.
pub(in crate::commands) fn picture(width: u32, height: u32) -> Vec<u8> {
    [b"i".as_slice(), &width.to_le_bytes(), &height.to_le_bytes()].concat()
}

fn reference(id: &str) -> PluginRef {
    PluginRef {
        id: id.to_owned(),
        hash: "0".repeat(64),
    }
}

/// What the plugin of the rig makes of `content`, as `view_file` runs it.
fn viewed(rig: &Rig, plugin: &PluginRef, content: Vec<u8>) -> io::Result<Viewed> {
    let (found, _place) = rig.plugins.viewer_for(plugin, "a.dat").expect("chosen");

    view_file(&found, "a.dat", &ViewFile::from_bytes(content), &Arc::default())
}

fn refusal_of(result: io::Result<Viewed>) -> (ErrorKind, String) {
    let error = result.err().expect("a refusal");
    assert!(is_refusal(&error), "{error}");

    (error.kind(), error.to_string())
}

#[test]
fn with_nothing_turned_on_a_request_is_refused_and_no_engine_is_made() {
    let rig = Rig::new();
    rig.put("view.wasm", &viewer("view", &["dat"]));

    let refused = rig.plugins.viewer_for(&reference("view"), "a.dat");
    assert_eq!(
        shown(refused),
        (IpcErrorCode::InvalidInput, "the plugin is not enabled".to_owned())
    );

    // Not even a listing was asked for, and turning nothing on makes no engine either.
    assert!(rig.enable(Vec::new()).is_empty());
    assert!(!rig.plugins.host_built());
    assert!(!Plugins::new(None).host_built());
}

#[test]
fn a_viewer_is_chosen_for_the_names_that_end_in_one_of_its_extensions() {
    let (rig, plugin) = rig_with_viewer();

    for name in ["a.dat", "A.DAT", "x.y.Dat", " .dat"] {
        assert!(rig.plugins.viewer_for(&plugin, name).is_ok(), "{name}");
    }

    for name in ["a.txt", "a.dat.txt", "dat", ".dat", "a.dat ", ""] {
        let refused = rig.plugins.viewer_for(&plugin, name);
        assert_eq!(
            shown(refused),
            (
                IpcErrorCode::InvalidInput,
                "the plugin does not show this kind of file".to_owned()
            ),
            "{name:?}"
        );
    }
}

#[test]
fn a_column_is_not_a_viewer_and_a_plugin_that_changed_is_not_the_one_turned_on() {
    let (rig, plugin) = rig_with_viewer();
    rig.put("echo.wasm", &echo("echo", 0));
    let column = rig.turn_on("echo");
    let both = rig.enable(vec![plugin.clone(), column.clone()]);
    assert_eq!(both.len(), 2);

    assert_eq!(
        shown(rig.plugins.viewer_for(&column, "a.dat")),
        (IpcErrorCode::InvalidInput, "the plugin does not show files".to_owned())
    );

    let stale = PluginRef {
        hash: "1".repeat(64),
        ..plugin
    };
    assert_eq!(
        shown(rig.plugins.viewer_for(&stale, "a.dat")),
        (
            IpcErrorCode::InvalidInput,
            "the plugin has changed; enable it again".to_owned()
        )
    );
}

#[test]
fn a_second_view_is_busy_until_the_first_ends_and_the_exit_refuses_one_that_has_not_started() {
    let (rig, plugin) = rig_with_viewer();

    let first = rig.plugins.viewer_for(&plugin, "a.dat").expect("the place");
    let (code, _) = shown(rig.plugins.viewer_for(&plugin, "a.dat"));
    assert_eq!(code, IpcErrorCode::Busy);
    drop(first);
    drop(
        rig.plugins
            .viewer_for(&plugin, "a.dat")
            .expect("the place is free again"),
    );

    let _taken = fill(&rig.plugins.shared.views, VIEW_THREADS);
    assert_eq!(shown(rig.plugins.viewer_for(&plugin, "a.dat")).0, IpcErrorCode::Busy);
    drop(_taken);

    rig.plugins.shut_down();
    assert_eq!(
        shown(rig.plugins.viewer_for(&plugin, "a.dat")),
        (IpcErrorCode::Io, "the read was cancelled".to_owned())
    );
}

#[test]
fn a_text_is_kept_as_the_bytes_the_plugin_made() {
    let (rig, plugin) = rig_with_viewer();

    let Viewed::Text(bytes) = viewed(&rig, &plugin, b"thello \xe2\x9c\x93".to_vec()).expect("a text") else {
        panic!("a text");
    };

    assert_eq!(bytes, "hello \u{2713}".as_bytes());
}

#[test]
fn a_picture_is_kept_as_its_size_and_its_pixels() {
    let (rig, plugin) = rig_with_viewer();

    let Viewed::Image { width, height, bytes } = viewed(&rig, &plugin, picture(3, 2)).expect("a picture") else {
        panic!("a picture");
    };

    assert_eq!((width, height), (3, 2));
    assert_eq!(bytes.len(), 8 + 3 * 2 * 4);
    assert_eq!(bytes[..8], [3, 0, 0, 0, 2, 0, 0, 0]);
    assert!(bytes[8..].iter().all(|byte| *byte == 127));
}

#[test]
fn what_a_plugin_cannot_show_is_told_in_fixed_words() {
    let (rig, plugin) = rig_with_viewer();
    let mut bad_size = b"b".to_vec();
    bad_size.extend_from_slice(&[2, 0, 0, 0, 2, 0, 0, 0]);
    let mut zero = b"z".to_vec();
    zero.extend_from_slice(&[0; 8]);

    assert_eq!(
        refusal_of(viewed(&rig, &plugin, b"n".to_vec())),
        (
            ErrorKind::Unsupported,
            "the plugin has nothing to show for this file".to_owned()
        )
    );
    assert_eq!(
        refusal_of(viewed(&rig, &plugin, Vec::new())),
        (
            ErrorKind::Unsupported,
            "the plugin has nothing to show for this file".to_owned()
        )
    );
    assert_eq!(
        refusal_of(viewed(&rig, &plugin, bad_size)),
        (ErrorKind::InvalidData, "the plugin's picture is not usable".to_owned())
    );
    assert_eq!(
        refusal_of(viewed(&rig, &plugin, zero)),
        (ErrorKind::InvalidData, "the plugin's picture is not usable".to_owned())
    );
    assert_eq!(
        refusal_of(viewed(&rig, &plugin, b"x".to_vec())),
        (ErrorKind::InvalidData, "the plugin failed".to_owned())
    );
    // The plugin that trapped is no worse for it.
    assert!(viewed(&rig, &plugin, b"tok".to_vec()).is_ok());
}

#[test]
fn a_file_over_what_a_plugin_is_handed_is_refused_before_the_plugin_runs_and_the_limit_itself_is_handed() {
    let (rig, plugin) = rig_with_viewer();
    // The first byte makes the plugin trap, so a text that says "too big" is one that never ran.
    let mut over = vec![0; MAX_VIEW_INPUT + 1];
    over[0] = b'x';

    assert_eq!(
        refusal_of(viewed(&rig, &plugin, over)),
        (ErrorKind::InvalidInput, "the file is too big for the plugin".to_owned())
    );

    let mut exactly = vec![0; MAX_VIEW_INPUT];
    exactly[0] = b'n';
    assert_eq!(
        refusal_of(viewed(&rig, &plugin, exactly)).0,
        ErrorKind::Unsupported,
        "it ran, and had nothing to show"
    );
}

#[test]
fn a_view_stops_when_its_flag_is_raised_whether_it_has_started_or_not() {
    let (rig, plugin) = rig_with_viewer();
    let (found, _place) = rig.plugins.viewer_for(&plugin, "a.dat").expect("chosen");
    let stopped: Arc<AtomicBool> = Arc::default();
    stopped.store(true, Ordering::Relaxed);

    let before = view_file(&found, "a.dat", &ViewFile::from_bytes(b"tx".to_vec()), &stopped).err();

    assert_eq!(before.expect("stopped").kind(), ErrorKind::Interrupted);

    // A plugin that never ends is stopped from outside, within a few ticks of the clock.
    let cancel: Arc<AtomicBool> = Arc::default();
    let flag = Arc::clone(&cancel);
    let runner = thread::spawn(move || view_file(&found, "a.dat", &ViewFile::from_bytes(b"l".to_vec()), &flag));
    thread::sleep(Duration::from_millis(200));
    let raised = Instant::now();
    cancel.store(true, Ordering::Relaxed);

    let error = runner.join().expect("the thread ends").err().expect("stopped");

    assert_eq!(error.kind(), ErrorKind::Interrupted);
    assert!(raised.elapsed() < Duration::from_secs(1), "{:?}", raised.elapsed());
}
