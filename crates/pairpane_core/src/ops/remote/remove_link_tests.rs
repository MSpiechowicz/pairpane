//! (Unix only: they use symbolic links and pipes.)
//!
//! A deletion never follows a link: a link to a file, to a folder or to nothing is removed as the link, and what it leads to
//! stays as it was.

use std::fs;
use std::os::unix::fs::symlink;
use std::sync::Arc;

use pretty_assertions::assert_eq;

use crate::model::Outcome;

use super::super::testing::{make_fifo, read, tree};
use super::remove_tests::delete;
use super::testing::{Fake, said};

/// What a link may lead to, outside the folder `d`: a file, and a folder with files in it.
const OUTSIDE: [&str; 5] = [
    "outside/",
    "outside/deep/",
    "outside/deep/x",
    "outside/secret.txt",
    "target.txt",
];

/// A server with what links lead to (`target.txt`, `outside/`), and a folder `d` with a link to each of them, a link to
/// nowhere and a link to the folder above.
fn with_links() -> Arc<Fake> {
    let server = Fake::new();

    server.put("target.txt", b"target");
    server.put("outside/secret.txt", b"secret");
    server.put("outside/deep/x", b"x");
    server.put("d/real.txt", b"real");

    symlink("../target.txt", server.at("d/file-link")).expect("link");
    symlink("../outside", server.at("d/dir-link")).expect("link");
    symlink("nowhere", server.at("d/dangling")).expect("link");
    symlink("..", server.at("d/up")).expect("link");

    server
}

/// What the links of `with_links` lead to holds still.
fn is_untouched(server: &Fake) {
    assert_eq!(
        tree(&server.at("")).iter().map(String::as_str).collect::<Vec<_>>(),
        OUTSIDE
    );
    assert_eq!(read(&server.at("target.txt")), b"target");
    assert_eq!(read(&server.at("outside/secret.txt")), b"secret");
    assert_eq!(read(&server.at("outside/deep/x")), b"x");
}

#[test]
fn the_links_of_a_folder_are_removed_as_links_and_what_they_lead_to_is_not_touched() {
    let server = with_links();

    let ended = delete(&server, &["d"]);

    assert_eq!(ended.outcome, Outcome::Done);
    assert_eq!(ended.errors.len(), 0, "{:?}", said(&ended));
    assert_eq!(
        (server.removes(), server.rmdirs()),
        (5, 1),
        "four links and a file, and the folder"
    );
    is_untouched(&server);
}

#[test]
fn a_link_asked_for_by_name_is_removed_as_the_link_whatever_it_leads_to() {
    let server = with_links();
    symlink("target.txt", server.at("to-file")).expect("link");
    symlink("outside", server.at("to-folder")).expect("link");
    symlink("nowhere", server.at("to-nothing")).expect("link");

    let ended = delete(&server, &["to-file", "to-folder", "to-nothing"]);

    assert_eq!(ended.outcome, Outcome::Done);
    assert_eq!(ended.errors.len(), 0, "{:?}", said(&ended));
    assert_eq!(
        (server.removes(), server.rmdirs()),
        (3, 0),
        "no link is a folder to remove"
    );
    assert_eq!(
        tree(&server.at("")),
        [
            "d/",
            "d/dangling",
            "d/dir-link",
            "d/file-link",
            "d/real.txt",
            "d/up",
            "outside/",
            "outside/deep/",
            "outside/deep/x",
            "outside/secret.txt",
            "target.txt"
        ]
    );
    assert_eq!(read(&server.at("target.txt")), b"target");
    assert_eq!(read(&server.at("outside/deep/x")), b"x");
}

#[test]
fn an_item_that_is_neither_a_file_nor_a_folder_is_removed_as_a_file() {
    let server = Fake::new();
    server.put("d/a.txt", b"a");
    make_fifo(&server.at("d/pipe"));

    let ended = delete(&server, &["d"]);

    assert_eq!(ended.errors.len(), 0, "{:?}", said(&ended));
    assert_eq!((server.removes(), server.rmdirs()), (2, 1));
    assert_eq!(tree(&server.at("")), Vec::<String>::new());
    assert!(fs::symlink_metadata(server.at("d")).is_err());
}
