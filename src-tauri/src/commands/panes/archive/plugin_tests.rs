//! `archive_open` on an archive that a plugin reads: its folders and files listed in the pane, read only, and what the
//! pane is told when the plugin is not there or cannot read the archive. The plugin is a real component
//! (`plugins/archive_tests.rs`).

use pairpane_core::model::{EntryKind, ListEvent, PaneCapabilities, PaneLocation};

use super::tests::{listed, message_of, names_of, opened};
use super::*;
use crate::commands::archives::fixtures::archive_in_folder;
use crate::commands::plugins::archive_tests::rig_with_reader;

#[test]
fn an_archive_a_plugin_reads_is_listed_in_the_pane_as_an_archive_and_read_only() {
    let (_rig, _plugin, archives) = rig_with_reader();
    let (_folder, archive) = archive_in_folder("pack.ark", b"a123");

    let events = listed(&Panes::default(), &archives, &archive, "", false);

    let ListEvent::Start {
        location, capabilities, ..
    } = &events[0]
    else {
        panic!("start comes first: {events:?}");
    };
    assert_eq!(
        location,
        &PaneLocation::Archive {
            archive: archive.clone(),
            dir: String::new()
        }
    );
    assert_eq!(*capabilities, PaneCapabilities::READ_ONLY);
    assert_eq!(
        names_of(&events),
        vec![("d".to_owned(), EntryKind::Dir), ("a.txt".to_owned(), EntryKind::File)]
    );

    let inside = listed(&Panes::default(), &archives, &archive, "d", false);
    assert_eq!(names_of(&inside), vec![("b.txt".to_owned(), EntryKind::File)]);
}

#[test]
fn the_same_archive_is_not_one_once_the_plugin_is_turned_off() {
    let (rig, _plugin, archives) = rig_with_reader();
    let (_folder, archive) = archive_in_folder("pack.ark", b"a123");
    listed(&Panes::default(), &archives, &archive, "", false);

    assert!(rig.enable(Vec::new()).is_empty());
    let (result, events) = opened(&Panes::default(), &archives, &archive, "", false);

    assert!(events.is_empty(), "a refused open sends no event: {events:?}");
    let error = result.expect_err("refused");
    assert_eq!(error.code(), IpcErrorCode::InvalidInput);
    assert_eq!(message_of(&error), "this is not an archive that can be opened");
}

#[test]
fn a_plugin_that_cannot_read_the_archive_rejects_the_open_without_a_path() {
    let (_rig, _plugin, archives) = rig_with_reader();
    let (folder, archive) = archive_in_folder("pack.ark", b"n");

    let (result, events) = opened(&Panes::default(), &archives, &archive, "", false);

    assert!(events.is_empty(), "{events:?}");
    let message = message_of(&result.expect_err("refused"));
    assert_eq!(message, "the plugin cannot read this archive");
    assert!(!message.contains(&folder.path().to_string_lossy().into_owned()));
}
