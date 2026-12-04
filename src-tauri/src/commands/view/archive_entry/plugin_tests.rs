//! `archive_view_open` and `archive_edit_open` on an archive that a plugin reads: an entry is read through the plugin into
//! the viewer or into a comparison's text, and the refusals (an entry the plugin cannot read, a plugin that is gone) are told
//! with fixed texts. The plugin is a real component (`plugins/archive_tests.rs`): `a123` lists `a.txt` ("hello"), a folder
//! `d` and `d/b.txt` ("123").

use pairpane_core::model::{EditOpened, IpcErrorCode, ViewKind};
use tauri::async_runtime::block_on;

use super::*;
use crate::commands::archives::fixtures::archive_in_folder;
use crate::commands::plugins::archive_tests::rig_with_reader;
use crate::commands::plugins::tests::shown;

fn view(viewer: &Viewer, archives: &Archives, archive: &str, dir: &str, name: &str) -> CommandResult<ViewOpened> {
    block_on(viewer.open_archive_entry(archives, archive.to_owned(), dir.to_owned(), name.to_owned()))
}

/// What the viewer session `opened` reads (at most 16 bytes of the start).
fn start_of(viewer: &Viewer, opened: &ViewOpened) -> Vec<u8> {
    block_on(viewer.bytes(opened.session, 0, 16)).expect("read")
}

fn edit(archives: &Archives, archive: &str, dir: &str, name: &str) -> CommandResult<EditOpened> {
    block_on(edit_entry(
        archives,
        (archive.to_owned(), dir.to_owned(), name.to_owned()),
        None,
        1024,
    ))
}

#[test]
fn an_entry_of_a_plugin_archive_opens_in_the_viewer() {
    let (_rig, _plugin, archives) = rig_with_reader();
    let (_folder, archive) = archive_in_folder("pack.ark", b"a123");
    let viewer = Viewer::default();

    let opened = view(&viewer, &archives, &archive, "", "a.txt").expect("opened");

    assert_eq!(
        (opened.name.as_str(), opened.size, &opened.kind),
        ("a.txt", 5, &ViewKind::Text)
    );
    assert_eq!(start_of(&viewer, &opened), b"hello");

    let inner = view(&viewer, &archives, &archive, "d", "b.txt").expect("opened");
    assert_eq!(start_of(&viewer, &inner), b"123");
}

#[test]
fn an_entry_of_a_plugin_archive_is_read_as_text_for_a_comparison_that_cannot_be_saved() {
    let (_rig, _plugin, archives) = rig_with_reader();
    let (_folder, archive) = archive_in_folder("pack.ark", b"a123");

    let opened = edit(&archives, &archive, "d", "b.txt").expect("read");

    let EditOpened::Text { document } = opened else {
        panic!("text: {opened:?}");
    };
    assert_eq!(document.text, "123");
    assert!(document.read_only);
    assert_eq!(
        edit(&archives, &archive, "", "gone.txt").expect_err("gone").code(),
        IpcErrorCode::NotFound
    );
}

#[test]
fn an_entry_the_plugin_cannot_read_is_refused_with_a_fixed_text_and_the_others_still_open() {
    let (_rig, _plugin, archives) = rig_with_reader();
    // `x`: the plugin traps when it reads the first entry; another entry is read by a session of its own.
    let (_folder, archive) = archive_in_folder("pack.ark", b"x123");
    let viewer = Viewer::default();

    let (code, text) = shown(view(&viewer, &archives, &archive, "", "a.txt"));
    assert_eq!(code, IpcErrorCode::Io);
    assert_eq!(text, "the plugin cannot read this entry");

    let inner = view(&viewer, &archives, &archive, "d", "b.txt").expect("opened");
    assert_eq!(start_of(&viewer, &inner), b"123");
}

#[test]
fn a_plugin_turned_off_after_the_listing_refuses_the_entry() {
    let (rig, _plugin, archives) = rig_with_reader();
    let (_folder, archive) = archive_in_folder("pack.ark", b"a123");
    view(&Viewer::default(), &archives, &archive, "", "a.txt").expect("opened");

    assert!(rig.enable(Vec::new()).is_empty());

    let (_, text) = shown(view(&Viewer::default(), &archives, &archive, "", "a.txt"));
    assert_eq!(text, "this is not an archive that can be opened");
    let (_, text) = shown(edit(&archives, &archive, "", "a.txt"));
    assert_eq!(text, "this is not an archive that can be opened");
}
