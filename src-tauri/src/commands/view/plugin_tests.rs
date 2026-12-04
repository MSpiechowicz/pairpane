//! Tests of `view_plugin`: what is refused before a thread is taken, a text and a picture held by a derived session that
//! reads like any file and ends with its parent, the one view at a time, the stop with the session, and the sources (a
//! folder and an archive entry). The plugin is a real component (`pairpane_plugins::testing`); see `plugins/viewer_tests.rs`
//! for the first byte of a file that chooses what it does.

use std::fs::File;
use std::thread;
use std::time::{Duration, Instant};

use pairpane_core::model::{PluginRef, PluginView, TextQuery, TextWindow};
use pairpane_plugins::MAX_VIEW_INPUT;
use tauri::async_runtime::block_on;
use tempfile::TempDir;

use super::tests::{code, open};
use super::*;
use crate::commands::archives::{
    Archives,
    fixtures::{archive_in_folder, item, tar_of},
};
use crate::commands::plugins::Plugins;
use crate::commands::plugins::tests::{Rig, shown};
use crate::commands::plugins::viewer::Viewed;
use crate::commands::plugins::viewer_tests::{picture, rig_with_viewer};
use crate::commands::testing::{folder_with, wait_until};

/// A viewer, the plugin of it that is turned on, a folder of files and where it is.
struct Setup {
    rig: Rig,
    plugin: PluginRef,
    viewer: Viewer,
    _folder: TempDir,
    path: String,
}

fn setup(files: &[(&str, &[u8])]) -> Setup {
    let (rig, plugin) = rig_with_viewer();
    let (folder, path) = folder_with(files);

    Setup {
        rig,
        plugin,
        viewer: Viewer::default(),
        _folder: folder,
        path,
    }
}

impl Setup {
    fn open(&self, name: &str) -> u32 {
        open(&self.viewer, &self.path, name).session
    }

    fn show(&self, session: u32) -> CommandResult<PluginView> {
        block_on(self.viewer.plugin_view(&self.rig.plugins, session, self.plugin.clone()))
    }

    /// What `show` makes of the text of a file, which is a text.
    fn shown_text(&self, session: u32) -> ViewOpened {
        match self.show(session).expect("a view") {
            PluginView::Text { opened } => opened,
            PluginView::Image { .. } => panic!("a text"),
        }
    }

    fn sessions(&self) -> Vec<u32> {
        self.viewer.lock().sessions.iter().map(|session| session.id).collect()
    }
}

fn window(viewer: &Viewer, session: u32) -> CommandResult<TextWindow> {
    block_on(viewer.text(
        session,
        TextQuery {
            encoding: "UTF-8".to_owned(),
            offset: 0,
            backward: false,
            lines: 10,
            snap: false,
        },
    ))
}

#[test]
fn a_text_is_a_session_of_its_own_that_reads_like_a_file_and_ends_with_its_parent() {
    let setup = setup(&[("a.dat", b"thello\nsecond line\n")]);
    let parent = setup.open("a.dat");

    let opened = setup.shown_text(parent);

    assert_ne!(opened.session, parent);
    assert_eq!(opened.name, "a.dat");
    assert_eq!(opened.size, 18);
    assert_eq!(opened.modified, None);
    assert_eq!(opened.kind, ViewKind::Text);
    assert_eq!(opened.encoding, "UTF-8");
    let lines: Vec<String> = window(&setup.viewer, opened.session)
        .expect("a window")
        .lines
        .into_iter()
        .map(|line| line.text)
        .collect();
    assert_eq!(lines, ["hello", "second line"]);
    assert_eq!(
        block_on(setup.viewer.bytes(opened.session, 0, 64)).expect("bytes"),
        b"hello\nsecond line\n"
    );

    setup.viewer.close(parent);

    assert_eq!(code(window(&setup.viewer, opened.session)), IpcErrorCode::NotFound);
    assert_eq!(setup.sessions(), Vec::<u32>::new());
    assert!(
        setup.rig.plugins.host_built(),
        "the plugin was turned on, which made the engine"
    );
}

#[test]
fn a_picture_is_a_session_that_holds_its_size_and_its_pixels() {
    let setup = setup(&[("p.dat", &picture(3, 2))]);
    let parent = setup.open("p.dat");

    let PluginView::Image { opened, width, height } = setup.show(parent).expect("a view") else {
        panic!("a picture");
    };

    assert_eq!((width, height), (3, 2));
    assert_eq!((opened.size, opened.kind.clone()), (8 + 24, ViewKind::Binary));
    let bytes = block_on(setup.viewer.bytes(opened.session, 0, 64)).expect("bytes");
    assert_eq!(bytes[..8], [3, 0, 0, 0, 2, 0, 0, 0]);
    assert_eq!(bytes[8..], [127; 24]);
}

#[test]
fn a_second_view_replaces_the_first_and_the_parent_stays() {
    let setup = setup(&[("a.dat", b"tone"), ("b.dat", b"tother")]);
    let (parent, other) = (setup.open("a.dat"), setup.open("b.dat"));

    let first = setup.shown_text(parent);
    let other_view = setup.shown_text(other);
    let second = setup.shown_text(parent);

    assert_ne!(first.session, second.session);
    assert_eq!(code(window(&setup.viewer, first.session)), IpcErrorCode::NotFound);
    assert_eq!(
        window(&setup.viewer, second.session).expect("held").lines[0].text,
        "one"
    );
    assert!(
        window(&setup.viewer, other_view.session).is_ok(),
        "another session's view is its own"
    );
    assert_eq!(setup.sessions().len(), 4);
    assert!(block_on(setup.viewer.bytes(parent, 0, 4)).is_ok());
}

#[test]
fn a_view_is_not_the_oldest_to_go_when_there_are_too_many_sessions_and_the_parent_is_never_closed_for_it() {
    let setup = setup(&[("a.dat", b"tone"), ("b.txt", b"x")]);
    let parent = setup.open("a.dat");
    let others: Vec<u32> = (1..MAX_SESSIONS).map(|_| setup.open("b.txt")).collect();
    assert_eq!(setup.sessions().len(), MAX_SESSIONS);

    let opened = setup.shown_text(parent);

    assert!(block_on(setup.viewer.bytes(parent, 0, 4)).is_ok(), "the parent is kept");
    assert!(window(&setup.viewer, opened.session).is_ok());
    assert_eq!(
        code(block_on(setup.viewer.bytes(others[0], 0, 1))),
        IpcErrorCode::NotFound
    );
    assert!(block_on(setup.viewer.bytes(others[1], 0, 1)).is_ok());
    assert_eq!(setup.sessions().len(), MAX_SESSIONS);

    // Opening more closes the oldest, which is the parent, and its view goes with it.
    setup.open("b.txt");
    assert_eq!(code(block_on(setup.viewer.bytes(parent, 0, 4))), IpcErrorCode::NotFound);
    assert_eq!(code(window(&setup.viewer, opened.session)), IpcErrorCode::NotFound);
}

#[test]
fn closing_every_session_closes_the_views_too() {
    let setup = setup(&[("a.dat", b"tone")]);
    let opened = setup.shown_text(setup.open("a.dat"));

    setup.viewer.close_all();

    assert_eq!(setup.sessions(), Vec::<u32>::new());
    assert_eq!(code(window(&setup.viewer, opened.session)), IpcErrorCode::NotFound);
}

#[test]
fn what_is_not_a_file_a_plugin_can_show_is_refused() {
    let setup = setup(&[("a.dat", b"tone"), ("a.txt", b"tone")]);
    let (parent, wrong) = (setup.open("a.dat"), setup.open("a.txt"));
    let opened = setup.shown_text(parent);
    let before = setup.sessions();

    assert_eq!(
        shown(setup.show(opened.session)),
        (
            IpcErrorCode::InvalidInput,
            "this view cannot be shown by a plugin".to_owned()
        )
    );
    assert_eq!(
        shown(setup.show(wrong)),
        (
            IpcErrorCode::InvalidInput,
            "the plugin does not show this kind of file".to_owned()
        )
    );
    assert_eq!(code(setup.show(4000)), IpcErrorCode::NotFound);
    assert_eq!(setup.sessions(), before);
}

#[test]
fn a_plugin_that_is_not_turned_on_or_is_not_a_viewer_is_refused_and_no_engine_is_made_for_it() {
    let (_folder, path) = folder_with(&[("a.dat", b"tone")]);
    let viewer = Viewer::default();
    let session = open(&viewer, &path, "a.dat").session;
    let none = Plugins::new(None);
    let asked = PluginRef {
        id: "view".to_owned(),
        hash: "0".repeat(64),
    };

    let refused = block_on(viewer.plugin_view(&none, session, asked.clone()));

    assert_eq!(
        shown(refused),
        (IpcErrorCode::InvalidInput, "the plugin is not enabled".to_owned())
    );
    assert!(!none.host_built());

    let setup = setup(&[("a.dat", b"tone")]);
    setup
        .rig
        .put("echo.wasm", &crate::commands::plugins::tests::echo("echo", 0));
    let column = setup.rig.turn_on("echo");
    let parent = setup.open("a.dat");
    let refused = block_on(setup.viewer.plugin_view(&setup.rig.plugins, parent, column));
    assert_eq!(
        shown(refused),
        (IpcErrorCode::InvalidInput, "the plugin does not show files".to_owned())
    );
}

#[test]
fn what_a_plugin_fails_at_is_told_in_fixed_words_and_leaves_no_session() {
    let setup = setup(&[
        ("trap.dat", b"x"),
        ("none.dat", b"n"),
        ("bad.dat", b"b\x02\0\0\0\x02\0\0\0"),
    ]);
    let sessions: Vec<u32> = ["trap.dat", "none.dat", "bad.dat"]
        .map(|name| setup.open(name))
        .to_vec();

    let failed: Vec<_> = sessions.iter().map(|session| shown(setup.show(*session))).collect();

    assert_eq!(
        failed,
        vec![
            (IpcErrorCode::Io, "the plugin failed".to_owned()),
            (
                IpcErrorCode::Unsupported,
                "the plugin has nothing to show for this file".to_owned()
            ),
            (IpcErrorCode::Io, "the plugin's picture is not usable".to_owned()),
        ]
    );
    assert_eq!(setup.sessions(), sessions);
}

#[test]
fn a_file_over_64_mib_is_refused_without_the_plugin_running() {
    let setup = setup(&[]);
    // A sparse file: its first byte is 0, which the plugin has nothing to show for, so an answer of that kind would show that
    // it ran.
    let big = File::create(std::path::Path::new(&setup.path).join("big.dat")).expect("file");
    big.set_len(u64::try_from(MAX_VIEW_INPUT).expect("fits") + 1)
        .expect("sparse");
    let session = setup.open("big.dat");

    let refused = setup.show(session);

    assert_eq!(
        shown(refused),
        (
            IpcErrorCode::InvalidInput,
            "the file is too big for the plugin".to_owned()
        )
    );
    assert_eq!(setup.sessions(), vec![session]);
}

#[test]
fn a_view_that_runs_makes_the_next_one_busy_and_closing_its_session_stops_it() {
    let setup = setup(&[("loop.dat", b"l"), ("a.dat", b"tone")]);
    let (looping, other) = (setup.open("loop.dat"), setup.open("a.dat"));
    let (viewer, plugins, plugin) = (setup.viewer.clone(), setup.rig.plugins.clone(), setup.plugin.clone());
    let runner = thread::spawn(move || block_on(viewer.plugin_view(&plugins, looping, plugin)));
    wait_until("the view to run", || setup.rig.plugins.view_running());

    assert_eq!(code(setup.show(other)), IpcErrorCode::Busy);

    let closed = Instant::now();
    setup.viewer.close(looping);
    let answer = runner.join().expect("the thread ends");

    assert_eq!(shown(answer), (IpcErrorCode::Io, "the read was cancelled".to_owned()));
    assert!(closed.elapsed() < Duration::from_secs(10), "{:?}", closed.elapsed());
    assert!(setup.shown_text(other).size > 0, "the place is free again");
}

#[test]
fn a_session_that_ended_while_the_plugin_ran_has_no_view_to_keep() {
    let viewer = Viewer::default();

    let kept = viewer.keep(7, "a.dat".to_owned(), Viewed::Text(b"late".to_vec()));

    assert_eq!(
        shown(kept),
        (IpcErrorCode::NotFound, "there is no such viewer session".to_owned())
    );
    assert!(viewer.lock().sessions.is_empty());
}

#[test]
fn an_exit_that_has_come_refuses_a_view() {
    let setup = setup(&[("a.dat", b"tone")]);
    let session = setup.open("a.dat");

    setup.rig.plugins.shut_down();

    assert_eq!(
        shown(setup.show(session)),
        (IpcErrorCode::Io, "the read was cancelled".to_owned())
    );
}

#[test]
fn an_entry_of_an_archive_is_shown_by_the_plugin_too() {
    let tar = tar_of(&[item("pairpane-view-test-plugin.dat", b"tfrom the archive")]);
    let (_folder, archive) = archive_in_folder("pack.tar", &tar);
    let (rig, plugin) = rig_with_viewer();
    let viewer = Viewer::default();
    let entry = block_on(viewer.open_archive_entry(
        &Archives::default(),
        archive,
        String::new(),
        "pairpane-view-test-plugin.dat".to_owned(),
    ))
    .expect("opened");

    let shown_view = block_on(viewer.plugin_view(&rig.plugins, entry.session, plugin)).expect("a view");

    let PluginView::Text { opened } = shown_view else {
        panic!("a text");
    };
    assert_eq!(
        block_on(viewer.bytes(opened.session, 0, 64)).expect("bytes"),
        b"from the archive"
    );
}
