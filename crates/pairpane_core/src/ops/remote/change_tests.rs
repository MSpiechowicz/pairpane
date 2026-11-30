//! A rename on a server and new folders: what they refuse before any call that changes the server, what they say when it
//! does not answer, and what they make.

use std::fs;
use std::io::{self, ErrorKind};

use pretty_assertions::assert_eq;

use crate::vfs::RemotePath;

use super::super::testing::tree;
use super::testing::Fake;
use super::{make_server_folders, rename_on_server};

pub(super) const TAKEN: &str = "An item with that name already exists.";

const GONE: &str = "This item or its folder no longer exists.";

pub(super) fn root() -> RemotePath {
    RemotePath::root()
}

/// Renames `from` to `to` in the root folder of `server`.
pub(super) fn rename(server: &Fake, from: &str, to: &str) -> io::Result<()> {
    rename_on_server(server, &root(), from, to)
}

/// Makes the folders of `relative` in the root folder of `server`.
pub(super) fn make(server: &Fake, relative: &str) -> io::Result<String> {
    make_server_folders(server, &root(), relative)
}

/// What `error` says, and the kind it has.
pub(super) fn told(error: &io::Error) -> (ErrorKind, String) {
    (error.kind(), error.to_string())
}

#[test]
fn a_file_and_a_folder_with_what_is_in_it_are_renamed() {
    let server = Fake::new();
    server.put("a.txt", b"file");
    server.put("dir/inside.txt", b"inside");

    rename(&server, "a.txt", "b.txt").expect("a file");
    rename(&server, "dir", "folder").expect("a folder");

    assert_eq!(tree(&server.at("")), ["b.txt", "folder/", "folder/inside.txt"]);
    assert_eq!(fs::read(server.at("b.txt")).expect("file"), b"file");
    assert_eq!(server.renames(), 2);
}

#[test]
fn a_rename_into_a_folder_below_the_top_is_made_there() {
    let server = Fake::new();
    server.put("up/a.txt", b"a");

    rename_on_server(
        server.as_ref(),
        &RemotePath::new("/up").expect("path"),
        "a.txt",
        "b.txt",
    )
    .expect("renamed");

    assert_eq!(tree(&server.at("")), ["up/", "up/b.txt"]);
}

/// Asserts that each rename of `pairs` is refused because something is at the new name, and that none reached the server.
pub(super) fn refused_as_taken(server: &Fake, pairs: &[(&str, &str)]) {
    for (from, to) in pairs {
        let error = rename(server, from, to).expect_err("something is there");

        assert_eq!(
            told(&error),
            (ErrorKind::AlreadyExists, TAKEN.to_owned()),
            "{from} to {to}"
        );
    }

    assert_eq!(server.renames(), 0, "no rename was asked for");
}

#[test]
fn a_rename_never_replaces_anything_and_asks_the_server_for_nothing() {
    let server = Fake::new();
    server.put("x.txt", b"x");
    server.put("y.txt", b"y");
    server.put("folder/inner", b"i");
    fs::create_dir(server.at("hollow")).expect("folder");

    let pairs: Vec<(&str, &str)> = ["x.txt", "folder"]
        .into_iter()
        .flat_map(|from| ["y.txt", "hollow", "x.txt"].map(|to| (from, to)))
        .collect();

    refused_as_taken(&server, &pairs);

    assert_eq!(fs::read(server.at("x.txt")).expect("a"), b"x");
    assert_eq!(fs::read(server.at("y.txt")).expect("b"), b"y");
    assert!(server.at("folder/inner").exists());
}

#[test]
fn an_item_whose_name_is_taken_when_the_server_is_asked_is_refused_in_the_same_words() {
    let server = Fake::new();
    server.put("a.txt", b"a");
    server.switch(|switches| switches.rename_errors = [Some(ErrorKind::AlreadyExists)].into());

    let error = rename(&server, "a.txt", "b.txt").expect_err("taken meanwhile");

    assert_eq!(told(&error), (ErrorKind::AlreadyExists, TAKEN.to_owned()));
    assert_eq!(server.renames(), 1);
}

#[test]
fn a_rename_of_what_is_gone_says_so_in_fixed_words() {
    let server = Fake::new();

    let item = rename(&server, "missing", "new").expect_err("no such item");
    let folder = rename_on_server(server.as_ref(), &RemotePath::new("/nowhere").expect("path"), "a", "b")
        .expect_err("no folder");

    assert_eq!(told(&item), (ErrorKind::NotFound, GONE.to_owned()));
    assert_eq!(told(&folder), (ErrorKind::NotFound, GONE.to_owned()));
}

#[test]
fn a_change_of_case_only_is_refused_by_a_server_that_does_not_tell_cases_apart() {
    let server = Fake::new();
    server.put("a.txt", b"a");
    server.switch(|switches| switches.case_insensitive = true);

    let error = rename(&server, "a.txt", "A.txt").expect_err("the same item");

    assert_eq!(error.kind(), ErrorKind::AlreadyExists);
    assert_eq!(server.renames(), 0);
}

#[test]
fn names_that_are_not_plain_names_of_a_server_are_refused_before_the_server_is_asked_anything() {
    let server = Fake::new();
    server.put("a.txt", b"a");
    let long = "n".repeat(256);

    for (from, to) in [
        ("a.txt", "x/y"),
        ("a.txt", ""),
        ("a.txt", ".."),
        ("a.txt", "."),
        ("a.txt", "x\\y"),
        ("a.txt", "x\0y"),
        ("a.txt", "x:y"),
        ("a.txt", "x."),
        ("a.txt", "x "),
        ("x.", "b"),
        ("x ", "b"),
        ("...", "b"),
        ("a.txt", long.as_str()),
        ("sub/a.txt", "b"),
        ("", "b"),
        ("..", "b"),
    ] {
        let error = rename(&server, from, to).expect_err("not a name");

        assert_eq!(error.kind(), ErrorKind::InvalidInput, "{from:?} to {to:?}");
        assert!(!error.to_string().contains("a.txt"), "{error}");
    }

    assert_eq!(server.round_trips(), 0, "the server was not looked at");
    assert_eq!(server.renames(), 0);
}

#[test]
fn a_rename_that_gets_no_answer_is_asked_once_and_says_the_item_may_or_may_not_be_renamed() {
    for kind in [ErrorKind::TimedOut, ErrorKind::ConnectionAborted] {
        let server = Fake::new();
        server.put("a.txt", b"a");
        server.switch(|switches| switches.rename_errors = [Some(kind)].into());

        let error = rename(&server, "a.txt", "b.txt").expect_err("no answer");

        assert_eq!(
            told(&error),
            (
                kind,
                "The server did not answer: the item may or may not have been renamed".to_owned()
            )
        );
        assert_eq!(server.renames(), 1, "{kind:?}: not asked again");
    }
}

#[test]
fn any_other_error_of_the_server_is_kept_as_it_is() {
    let server = Fake::new();
    server.put("a.txt", b"a");
    server.switch(|switches| switches.rename_errors = [Some(ErrorKind::PermissionDenied)].into());

    let error = rename(&server, "a.txt", "b.txt").expect_err("refused");

    assert_eq!(error.kind(), ErrorKind::PermissionDenied);
    assert_eq!(server.renames(), 1);
}

#[test]
fn a_server_that_cannot_say_where_a_folder_is_refuses_a_rename_and_a_new_folder() {
    let server = Fake::new();
    server.put("a.txt", b"a");
    server.switch(|switches| switches.no_realpath = true);

    let renamed = rename(&server, "a.txt", "b.txt").expect_err("refused");
    let made = make(&server, "new").expect_err("refused");

    assert_eq!(
        told(&renamed),
        (
            ErrorKind::Unsupported,
            "this server cannot tell where a folder is, so its items cannot be renamed".to_owned()
        )
    );
    assert_eq!(
        told(&made),
        (
            ErrorKind::Unsupported,
            "this server cannot tell where a folder is, so folders cannot be made in it".to_owned()
        )
    );
    assert_eq!((server.renames(), server.mkdirs()), (0, 0));
}

#[test]
fn a_rename_or_a_new_folder_in_a_file_is_refused() {
    let server = Fake::new();
    server.put("f.txt", b"f");
    let file = RemotePath::new("/f.txt").expect("path");

    let renamed = rename_on_server(server.as_ref(), &file, "a", "b").expect_err("not a folder");
    let made = make_server_folders(server.as_ref(), &file, "new").expect_err("not a folder");

    assert_eq!(
        told(&renamed),
        (
            ErrorKind::InvalidInput,
            "the item is not in a folder on the server".to_owned()
        )
    );
    assert_eq!(
        told(&made),
        (
            ErrorKind::InvalidInput,
            "the place for the folder is not a folder on the server".to_owned()
        )
    );
}

#[test]
fn nested_folders_are_made_one_inside_the_other_and_the_first_is_returned() {
    let server = Fake::new();

    let first = make(&server, "a/b/c").expect("made");

    assert_eq!(first, "a");
    assert_eq!(tree(&server.at("")), ["a/", "a/b/", "a/b/c/"]);
    assert_eq!(server.mkdirs(), 3);
}

#[test]
fn folders_that_are_on_the_way_are_used_and_only_the_missing_ones_are_made() {
    let server = Fake::new();
    server.put("a/keep.txt", b"keep");

    let first = make(&server, "a/b").expect("made");

    assert_eq!(first, "a");
    assert_eq!(tree(&server.at("")), ["a/", "a/b/", "a/keep.txt"]);
    assert_eq!(server.mkdirs(), 1);
}

#[cfg(unix)]
#[test]
fn a_new_folder_has_the_mode_0o755_less_what_the_server_takes_off() {
    use std::os::unix::fs::PermissionsExt;

    let server = Fake::new();

    make(&server, "a").expect("made");

    let mode = fs::metadata(server.at("a")).expect("folder").permissions().mode() & 0o777;

    assert_eq!(mode & !0o755, 0, "{mode:o}");
    assert_eq!(mode & 0o700, 0o700, "{mode:o}");
}

#[test]
fn a_last_folder_that_is_there_already_is_refused_whatever_it_is_and_nothing_is_made() {
    let server = Fake::new();
    server.put("file", b"f");
    fs::create_dir_all(server.at("a/b")).expect("folders");

    for relative in ["a", "a/b", "file", "a/file", "a/b"] {
        server.put("a/file", b"f");

        let error = make(&server, relative).expect_err("taken");

        assert_eq!(told(&error), (ErrorKind::AlreadyExists, TAKEN.to_owned()), "{relative}");
    }

    assert_eq!(server.mkdirs(), 0, "no folder was asked for");
}

#[test]
fn a_file_on_the_way_is_refused_and_nothing_is_made() {
    let server = Fake::new();
    server.put("file", b"f");

    let error = make(&server, "file/inside").expect_err("not a folder");

    assert_eq!(
        told(&error),
        (
            ErrorKind::InvalidInput,
            "nothing is made through a link or a file".to_owned()
        )
    );
    assert_eq!(server.mkdirs(), 0);
}

#[test]
fn paths_that_are_not_folder_paths_are_refused_before_the_server_is_asked_anything() {
    let server = Fake::new();
    let deep = vec!["d"; super::super::MAX_FOLDER_DEPTH + 1].join("/");
    let long = "n".repeat(256);

    for relative in [
        "",
        "/a",
        "a/",
        "a//b",
        "a/./b",
        "a/../b",
        "a\\b",
        "a/x:y",
        "a/x.",
        "x ",
        "a/\0",
        long.as_str(),
        deep.as_str(),
    ] {
        let error = make(&server, relative).expect_err("not a path");

        assert_eq!(error.kind(), ErrorKind::InvalidInput, "{relative:?}");
    }

    assert_eq!(server.round_trips(), 0);
    assert_eq!(server.mkdirs(), 0);
    assert_eq!(tree(&server.at("")), Vec::<String>::new());
}

#[test]
fn a_folder_made_when_the_server_gets_no_answer_is_asked_once_and_may_or_may_not_be_made() {
    for kind in [ErrorKind::TimedOut, ErrorKind::ConnectionAborted] {
        let server = Fake::new();
        server.switch(|switches| switches.fail_make_dir = Some(kind));

        let error = make(&server, "a/b").expect_err("no answer");

        assert_eq!(
            told(&error),
            (
                kind,
                "The server did not answer: the folder may or may not have been made".to_owned()
            )
        );
        assert_eq!(
            server.mkdirs(),
            1,
            "{kind:?}: not asked again, and the next folder not tried"
        );
    }
}

#[test]
fn a_name_taken_or_a_folder_gone_when_the_folder_is_made_is_said_in_fixed_words() {
    let server = Fake::new();

    server.switch(|switches| switches.fail_make_dir = Some(ErrorKind::AlreadyExists));
    let taken = make(&server, "a").expect_err("taken meanwhile");
    server.switch(|switches| switches.fail_make_dir = Some(ErrorKind::NotFound));
    let gone = make(&server, "a").expect_err("folder gone");
    server.switch(|switches| switches.fail_make_dir = Some(ErrorKind::PermissionDenied));
    let refused = make(&server, "a").expect_err("refused");

    assert_eq!(told(&taken), (ErrorKind::AlreadyExists, TAKEN.to_owned()));
    assert_eq!(told(&gone), (ErrorKind::NotFound, GONE.to_owned()));
    assert_eq!(refused.kind(), ErrorKind::PermissionDenied);
}

#[test]
fn folders_made_before_a_failure_stay() {
    let server = Fake::new();
    // The look at the second folder, once the first is made, is the one the server fails.
    server.switch(|switches| switches.fail_lstats_from = Some(2));

    let error = make(&server, "a/b/c").expect_err("a look that fails");

    assert_eq!(error.to_string(), "the server could not look at it");
    assert_eq!(tree(&server.at("")), ["a/"]);
    assert_eq!(server.mkdirs(), 1);
}
