use std::io;

use super::super::MAX_FOLDER_DEPTH;
use super::server_folder_steps;

fn refused(relative: &str) -> String {
    let error = server_folder_steps(relative).expect_err("the path must be refused");

    assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{relative:?}");

    error.to_string()
}

#[test]
fn a_path_is_split_at_each_slash() {
    assert_eq!(server_folder_steps("a/b/c").expect("steps"), ["a", "b", "c"]);
    assert_eq!(server_folder_steps("one").expect("steps"), ["one"]);
}

#[test]
fn names_that_only_a_server_on_windows_would_read_otherwise_are_refused() {
    for relative in [
        "a\\b",
        "a/b\\..\\..\\x",
        "D:x",
        "a/D:",
        "a:$DATA",
        "a/..  ",
        "LONGNA~1.TXT",
        " ",
        "a/. .",
    ] {
        refused(relative);
    }

    // A colon that is only part of a name is a name like any other.
    assert_eq!(server_folder_steps("12:30.log").expect("steps"), ["12:30.log"]);
}

#[test]
fn an_empty_part_a_dot_and_a_nul_are_refused() {
    for relative in ["", "/", "/a", "a/", "a//b", ".", "..", "a/./b", "a/../b", "a/b\0c"] {
        refused(relative);
    }
}

#[test]
fn a_name_is_at_most_255_bytes_and_a_path_at_most_the_depth_of_a_folder_tree() {
    assert_eq!(server_folder_steps(&"n".repeat(255)).expect("steps").len(), 1);
    refused(&"n".repeat(256));

    // Bytes, not characters: 128 letters of two bytes each are too long.
    refused(&"\u{e9}".repeat(128));
    assert_eq!(server_folder_steps(&"\u{e9}".repeat(127)).expect("steps").len(), 1);

    let deepest = vec!["d"; MAX_FOLDER_DEPTH].join("/");
    assert_eq!(server_folder_steps(&deepest).expect("steps").len(), MAX_FOLDER_DEPTH);
    refused(&format!("{deepest}/d"));
}

#[test]
fn what_is_said_of_a_refused_path_never_holds_a_part_of_it() {
    for relative in ["secret\\name", "ok/secret:$DATA", "secret//name", &"s3cret".repeat(60)] {
        let said = refused(relative);

        assert!(!said.contains("secret") && !said.contains("s3cret"), "{said}");
    }
}
