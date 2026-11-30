//! A deletion refuses what a server on Windows reads as another item: a name with a trailing dot or space, of only dots, a
//! drive or a stream. Such a name that was chosen is an item that failed; one that is listed is skipped and keeps its folder.

use std::fs;

use pretty_assertions::assert_eq;

use crate::model::Outcome;
use crate::vfs::RemoteKind;

use super::super::testing::{Rig, tree};
use super::remove_tests::delete;
use super::testing::{Fake, remove, said};

const UNSAFE: &str = "This name cannot be deleted safely: a server on Windows reads it as another item";

/// A server that drops trailing dots and spaces, as one on Windows does, holding the folder `victim`.
fn windows_like() -> std::sync::Arc<Fake> {
    let server = Fake::new();

    server.put("victim/keep.txt", b"k");
    server.switch(|switches| switches.case_insensitive = true);

    server
}

#[test]
fn a_chosen_name_with_a_trailing_dot_or_space_that_a_server_reads_as_another_item_removes_nothing() {
    for name in ["victim.", "victim ", "victim. ."] {
        let server = windows_like();

        let ended = delete(&server, &[name]);

        assert_eq!(ended.outcome, Outcome::Done, "{name:?}");
        assert_eq!(said(&ended), [UNSAFE], "{name:?}");
        assert_eq!(ended.errors[0].path, name);
        assert_eq!(
            (server.removes(), server.rmdirs()),
            (0, 0),
            "{name:?}: nothing was asked for"
        );
        assert_eq!(tree(&server.at("")), ["victim/", "victim/keep.txt"], "{name:?}");
    }
}

#[test]
fn a_chosen_name_of_only_dots_does_not_remove_the_folder_it_is_asked_from() {
    let server = Fake::new();

    server.put("work/a.txt", b"a");
    server.switch(|switches| switches.case_insensitive = true);

    let ended = Rig::new().run(remove(&server, "/work", &["..."]));

    assert_eq!(said(&ended), [UNSAFE]);
    assert_eq!((server.removes(), server.rmdirs()), (0, 0));
    assert_eq!(tree(&server.at("")), ["work/", "work/a.txt"], "/work is intact");
}

#[test]
fn a_chosen_name_that_is_a_drive_or_a_stream_removes_nothing_and_a_plain_one_beside_it_is_removed() {
    let server = Fake::new();

    server.put("a.txt", b"a");

    let ended = delete(&server, &["D:x", "a:$DATA", "a.txt"]);

    assert_eq!(said(&ended), [UNSAFE, UNSAFE]);
    assert_eq!(
        tree(&server.at("")),
        Vec::<String>::new(),
        "the names that are fine went"
    );
}

#[test]
fn a_listed_name_that_a_server_reads_as_another_item_is_skipped_and_keeps_its_folder() {
    let server = Fake::new();

    server.put("d/a.txt", b"a");
    server.switch(|switches| {
        switches.extra_entries = vec![("x.".to_owned(), RemoteKind::File), ("y ".to_owned(), RemoteKind::Dir)];
    });

    let ended = delete(&server, &["d"]);

    assert_eq!(ended.outcome, Outcome::Done);
    assert_eq!(ended.skipped, 2);
    assert_eq!(
        said(&ended),
        Vec::<String>::new(),
        "a folder kept for that is not reported again"
    );
    assert_eq!(tree(&server.at("")), ["d/"], "what is plain went, and the folder stays");
    assert_eq!((server.removes(), server.rmdirs()), (1, 0));
    assert!(fs::symlink_metadata(server.at("d")).is_ok());
}
