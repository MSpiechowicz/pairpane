//! (Unix only: they use symbolic links.)
//!
//! A rename and a new folder never act through a link: a link is renamed as the link, one at the new name refuses the
//! rename, and a folder swapped for a link before the call changes nothing, or, during the call, is reported.

use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::symlink;

use pretty_assertions::assert_eq;

use crate::vfs::RemotePath;

use super::super::testing::{read, tree};
use super::change_tests::{TAKEN, make, refused_as_taken, rename, told};
use super::down_swap_tests::{swap_for_victim, with_victim};
use super::remove_safety_tests::acting_before_the_check;
use super::testing::Fake;
use super::{make_server_folders, rename_on_server};

/// What a rename says when the folder is a link by the time it is asked.
const RENAME_ELSEWHERE: &str =
    "the folder on the server changed during the rename; something in another folder may have been renamed";

fn sub() -> RemotePath {
    RemotePath::new("/sub").expect("path")
}

#[test]
fn a_link_is_renamed_as_the_link_and_what_it_leads_to_is_not_touched() {
    let server = Fake::new();
    server.put("target.txt", b"target");
    server.put("folder/x", b"x");

    for (name, leads_to) in [
        ("link", "target.txt"),
        ("folder-link", "folder"),
        ("dangling", "nowhere"),
    ] {
        symlink(leads_to, server.at(name)).expect("link");
    }

    for (from, to) in [
        ("link", "renamed"),
        ("folder-link", "renamed-folder"),
        ("dangling", "renamed-dangling"),
    ] {
        rename(&server, from, to).expect("renamed");

        assert!(fs::symlink_metadata(server.at(to)).expect("link").is_symlink(), "{to}");
        assert!(fs::symlink_metadata(server.at(from)).is_err(), "{from}");
    }

    assert_eq!(
        fs::read_link(server.at("renamed")).expect("link").to_str(),
        Some("target.txt")
    );
    assert_eq!(
        fs::read_link(server.at("renamed-folder")).expect("link").to_str(),
        Some("folder")
    );
    assert_eq!(read(&server.at("target.txt")), b"target");
    assert_eq!(read(&server.at("folder/x")), b"x");
}

#[test]
fn a_link_at_the_new_name_refuses_the_rename_even_one_that_leads_nowhere() {
    let server = Fake::new();
    server.put("a.txt", b"a");
    server.put("folder/x", b"x");
    symlink("a.txt", server.at("file-link")).expect("link");
    symlink("folder", server.at("folder-link")).expect("link");
    symlink("nowhere", server.at("dangling")).expect("link");

    refused_as_taken(
        &server,
        &[
            ("a.txt", "dangling"),
            ("folder", "dangling"),
            ("file-link", "dangling"),
            ("a.txt", "folder-link"),
            ("a.txt", "file-link"),
        ],
    );

    assert_eq!(
        fs::read_link(server.at("dangling")).expect("link").to_str(),
        Some("nowhere")
    );
    assert_eq!(read(&server.at("a.txt")), b"a");
    assert_eq!(read(&server.at("folder/x")), b"x");
}

#[test]
fn a_link_at_the_end_of_the_new_folders_is_refused_and_one_on_the_way_is_not_gone_through() {
    let server = with_victim();
    symlink("nowhere", server.at("dangling")).expect("link");
    symlink("victim", server.at("through")).expect("link");

    let last = make(&server, "dangling").expect_err("something is there");
    let way = make(&server, "through/new").expect_err("a link on the way");

    assert_eq!(told(&last), (ErrorKind::AlreadyExists, TAKEN.to_owned()));
    assert_eq!(
        told(&way),
        (
            ErrorKind::InvalidInput,
            "nothing is made through a link or a file".to_owned()
        )
    );
    assert_eq!(server.mkdirs(), 0);
    assert_eq!(
        tree(&server.at("victim")),
        ["s.txt"],
        "nothing was made where the link leads"
    );
}

#[test]
fn a_folder_that_is_a_link_for_a_server_that_does_not_resolve_links_refuses_a_rename_and_a_new_folder() {
    let server = with_victim();
    symlink("sub", server.at("chosen")).expect("link");
    server.switch(|switches| switches.lexical_realpath = true);
    let chosen = RemotePath::new("/chosen").expect("path");

    let renamed = rename_on_server(server.as_ref(), &chosen, "s.txt", "t.txt").expect_err("refused");
    let made = make_server_folders(server.as_ref(), &chosen, "new").expect_err("refused");

    assert_eq!(
        told(&renamed),
        (
            ErrorKind::Unsupported,
            "this server does not say where a linked folder really is, so its items cannot be renamed through a link"
                .to_owned()
        )
    );
    assert_eq!(
        told(&made),
        (
            ErrorKind::Unsupported,
            "this server does not say where a linked folder really is, so folders cannot be made in it through a link"
                .to_owned()
        )
    );
    assert_eq!((server.renames(), server.mkdirs()), (0, 0));
    assert_eq!(tree(&server.at("sub")), ["s.txt"]);
}

#[test]
fn a_folder_swapped_for_a_link_right_before_the_check_changes_nothing() {
    let server = with_victim();

    for (renaming, said) in [
        (true, "The folder on the server changed, so the item was not renamed"),
        (
            false,
            "The folder on the server changed, so the new folder was not made",
        ),
    ] {
        let meddled = acting_before_the_check(&server, swap_for_victim(&server, "sub"));

        let error = if renaming {
            rename_on_server(meddled.as_ref(), &sub(), "s.txt", "t.txt")
        } else {
            make_server_folders(meddled.as_ref(), &sub(), "new").map(drop)
        }
        .expect_err("the folder is not where it was");

        assert_eq!(
            told(&error),
            (ErrorKind::Other, said.to_owned()),
            "renaming: {renaming}"
        );
        assert_eq!((server.renames(), server.mkdirs()), (0, 0), "renaming: {renaming}");
        assert_eq!(tree(&server.at("victim")), ["s.txt"], "renaming: {renaming}");
        fs::remove_file(server.at("sub")).expect("the link");
        fs::rename(server.at("sub.real"), server.at("sub")).expect("put back");
    }
}

#[test]
fn a_folder_swapped_for_a_link_during_a_rename_is_reported() {
    let server = with_victim();
    server.switch(|switches| switches.at_rename = Some((1, swap_for_victim(&server, "sub"))));

    let error = rename_on_server(server.as_ref(), &sub(), "s.txt", "t.txt").expect_err("it went elsewhere");

    assert_eq!(told(&error), (ErrorKind::Other, RENAME_ELSEWHERE.to_owned()));
    assert_eq!(
        tree(&server.at("victim")),
        ["t.txt"],
        "the rename was done where the link leads, and said so"
    );
    assert_eq!(server.renames(), 1);
}

#[test]
fn a_folder_swapped_for_a_link_during_the_making_of_a_folder_is_reported() {
    let server = with_victim();
    server.switch(|switches| {
        switches.after_realpath = Some(("/sub".to_owned(), swap_for_victim(&server, "sub")));
    });

    let error = make(&server, "sub/new").expect_err("it went elsewhere");

    assert_eq!(
        told(&error),
        (
            ErrorKind::Other,
            "the folder on the server changed while a folder was made in it; the folder may be in another folder"
                .to_owned()
        )
    );
    assert_eq!(
        tree(&server.at("victim")),
        ["new/", "s.txt"],
        "made where the link leads, and said so"
    );
    assert_eq!(server.mkdirs(), 1);
}
