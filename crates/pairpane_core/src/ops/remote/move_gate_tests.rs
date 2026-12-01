//! A server that does not tell the exact size and time of a file takes copies but no move: a move is refused with a fixed
//! text before anything is written or removed, on either side.

use pretty_assertions::assert_eq;

use crate::model::OpKind;

use super::super::testing::{Rig, has_no_partial_files, pattern, put, read, temp, tree};
use super::testing::{Fake, failure, fetch, send};
use super::words::{MOVE_NEEDS_EXACT, MOVE_NEEDS_SECURE};

#[test]
fn a_move_from_a_server_that_is_copy_only_is_refused_and_nothing_changes() {
    let server = Fake::new();
    server.put("docs/a.txt", b"alpha");
    server.put("docs/deep/b.bin", &pattern(70_000));
    server.put("c.txt", b"c");
    server.switch(|switches| switches.copy_only = true);
    let local = temp();

    let ended = fetch(&mut Rig::new(), OpKind::Move, &server, &["docs", "c.txt"], local.path());

    assert_eq!(failure(&ended), MOVE_NEEDS_EXACT);
    assert_eq!(tree(local.path()), Vec::<String>::new(), "nothing was written here");
    assert_eq!(
        tree(&server.at("")),
        ["c.txt", "docs/", "docs/a.txt", "docs/deep/", "docs/deep/b.bin"],
        "nothing was removed there"
    );
    assert_eq!((server.removes(), server.rmdirs()), (0, 0));
    assert_eq!(server.handles(), 0);
}

#[test]
fn a_move_to_a_server_that_is_copy_only_is_refused_and_nothing_changes() {
    let local = temp();
    put(local.path(), "docs/a.txt", b"alpha");
    put(local.path(), "c.txt", b"c");
    let server = Fake::new();
    server.switch(|switches| switches.copy_only = true);

    let ended = send(&mut Rig::new(), OpKind::Move, &server, local.path(), &["docs", "c.txt"]);

    assert_eq!(failure(&ended), MOVE_NEEDS_EXACT);
    assert_eq!(
        tree(local.path()),
        ["c.txt", "docs/", "docs/a.txt"],
        "nothing was removed here"
    );
    assert_eq!(
        tree(&server.at("")),
        Vec::<String>::new(),
        "nothing was written there, not even a probe"
    );
    assert_eq!((server.writers(), server.mkdirs(), server.renames()), (0, 0, 0));
    assert!(has_no_partial_files(local.path()));
}

#[test]
fn a_server_that_is_reached_without_encryption_is_refused_a_move_in_its_own_words() {
    let local = temp();
    put(local.path(), "a.txt", b"alpha");
    let server = Fake::new();
    server.put("b.txt", b"beta");
    server.switch(|switches| {
        switches.copy_only = true;
        switches.unencrypted = true;
    });

    let ended = send(&mut Rig::new(), OpKind::Move, &server, local.path(), &["a.txt"]);

    assert_eq!(failure(&ended), MOVE_NEEDS_SECURE);
    assert_eq!(tree(local.path()), ["a.txt"], "nothing was removed here");

    let down = temp();
    let ended = fetch(&mut Rig::new(), OpKind::Move, &server, &["b.txt"], down.path());

    assert_eq!(failure(&ended), MOVE_NEEDS_SECURE);
    assert_eq!(tree(down.path()), Vec::<String>::new());
    assert!(server.at("b.txt").exists(), "nothing was removed there");
}

#[test]
fn copies_to_and_from_a_server_that_is_copy_only_still_work() {
    let server = Fake::new();
    server.put("a.txt", b"from the server");
    server.switch(|switches| switches.copy_only = true);
    let local = temp();
    put(local.path(), "b.txt", b"from here");

    let down = temp();
    let ended = fetch(&mut Rig::new(), OpKind::Copy, &server, &["a.txt"], down.path());
    assert_eq!(ended.errors.len(), 0, "{:?}", ended.errors);
    assert_eq!(read(&down.path().join("a.txt")), b"from the server");
    assert!(server.at("a.txt").exists(), "the original stays");

    let ended = send(&mut Rig::new(), OpKind::Copy, &server, local.path(), &["b.txt"]);
    assert_eq!(ended.errors.len(), 0, "{:?}", ended.errors);
    assert_eq!(read(&server.at("b.txt")), b"from here");
    assert_eq!(tree(local.path()), ["b.txt"], "the original stays");
}

#[test]
fn a_server_that_tells_exact_facts_takes_a_move() {
    let local = temp();
    put(local.path(), "a.txt", b"alpha");
    let server = Fake::new();

    let ended = send(&mut Rig::new(), OpKind::Move, &server, local.path(), &["a.txt"]);

    assert_eq!(ended.errors.len(), 0, "{:?}", ended.errors);
    assert_eq!(read(&server.at("a.txt")), b"alpha");
    assert_eq!(tree(local.path()), Vec::<String>::new());
}
