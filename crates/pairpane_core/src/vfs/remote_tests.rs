//! The paths, names and defaults of the contract in `remote`.

use std::io;
use std::sync::atomic::AtomicBool;

use pretty_assertions::assert_eq;

use crate::model::SiteId;

use super::{MAX_REMOTE_PATH, RemoteEntry, RemoteFs, RemoteMeta, RemotePath, is_remote_name};

fn path(text: &str) -> RemotePath {
    RemotePath::new(text).expect("valid path")
}

#[test]
fn valid_paths_are_kept_as_written() {
    for text in ["/", "/home", "/home/me/.config", "/a b/ü/-x"] {
        assert_eq!(path(text).as_str(), text);
    }
}

#[test]
fn invalid_paths_are_refused_without_naming_them() {
    let long = format!("/{}", "a".repeat(MAX_REMOTE_PATH));
    let refused = [
        "", "home", "./a", "/a/", "//", "/a//b", "/a/./b", "/a/..", "/..", "/a\0b", &long,
    ];

    for text in refused {
        let error = RemotePath::new(text).expect_err("refused");
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{text:?}");
        assert!(!error.to_string().contains("home"), "the message names no path");
    }
}

#[test]
fn the_longest_path_is_accepted() {
    let longest = format!("/{}", "a".repeat(MAX_REMOTE_PATH - 1));

    assert_eq!(path(&longest).as_str().len(), MAX_REMOTE_PATH);
}

#[test]
fn join_adds_one_plain_name() {
    assert_eq!(path("/").join("etc").expect("joined").as_str(), "/etc");
    assert_eq!(path("/etc").join("hosts").expect("joined").as_str(), "/etc/hosts");
    assert_eq!(path("/a").join("b c").expect("joined").as_str(), "/a/b c");
}

#[test]
fn join_refuses_what_is_not_a_plain_name() {
    for name in ["", ".", "..", "a/b", "/a", "a\0"] {
        let error = path("/etc").join(name).expect_err("refused");
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{name:?}");
    }
}

#[test]
fn join_refuses_to_pass_the_length_cap() {
    let full = path(&format!("/{}", "a".repeat(MAX_REMOTE_PATH - 3)));
    let one_short = path(&format!("/{}", "a".repeat(MAX_REMOTE_PATH - 4)));

    assert_eq!(full.join("b").expect("at the cap").as_str().len(), MAX_REMOTE_PATH);
    assert!(
        path(&format!("/{}", "a".repeat(MAX_REMOTE_PATH - 2)))
            .join("b")
            .is_err()
    );
    assert!(one_short.join("b").is_ok());
}

#[test]
fn parent_goes_up_to_the_root_and_stops() {
    assert_eq!(path("/a/b").parent(), Some(path("/a")));
    assert_eq!(path("/a").parent(), Some(RemotePath::root()));
    assert_eq!(RemotePath::root().parent(), None);
}

#[test]
fn components_run_from_the_root_down() {
    assert_eq!(path("/a/b c/d").components().collect::<Vec<_>>(), ["a", "b c", "d"]);
    assert_eq!(RemotePath::root().components().count(), 0);
}

#[test]
fn remote_names_are_plain_names() {
    for name in ["a", "a b", ".hidden", "...", "ü"] {
        assert!(is_remote_name(name), "{name:?}");
    }

    for name in ["", ".", "..", "a/b", "/", "a\0"] {
        assert!(!is_remote_name(name), "{name:?}");
    }
}

/// A server that only browses.
struct Browsing;

impl RemoteFs for Browsing {
    fn site(&self) -> SiteId {
        SiteId(1)
    }

    fn label(&self) -> &str {
        "me@host"
    }

    fn read_dir(&self, _: &RemotePath, _: &AtomicBool) -> io::Result<Vec<RemoteEntry>> {
        Ok(Vec::new())
    }

    fn stat(&self, _: &RemotePath) -> io::Result<Option<RemoteMeta>> {
        Ok(None)
    }

    fn read_link(&self, _: &RemotePath) -> io::Result<String> {
        Err(io::ErrorKind::NotFound.into())
    }
}

#[test]
fn a_server_that_only_browses_refuses_the_rest_without_naming_a_path() {
    let server = Browsing;
    let secret = path("/secret/name");
    let refused = [
        server.lstat(&secret).map(|_| ()),
        server
            .lstat_many(std::slice::from_ref(&secret), &AtomicBool::new(false))
            .remove(0)
            .map(|_| ()),
        server.realpath(&secret).map(|_| ()),
        server.open_read(&secret).map(|_| ()),
        server.remove_file(&secret),
        server.remove_dir(&secret),
    ];

    for result in refused {
        let error = result.expect_err("refused");
        assert_eq!(error.kind(), io::ErrorKind::Unsupported);
        assert!(!error.to_string().contains("secret"), "the message names no path");
    }
}

#[test]
fn many_looks_default_to_one_answer_for_each_path_and_stop_with_an_interrupt_once_cancelled() {
    let paths = [path("/a"), path("/a/b"), path("/a/b/c")];

    for (cancelled, kind) in [(false, io::ErrorKind::Unsupported), (true, io::ErrorKind::Interrupted)] {
        let answers = Browsing.lstat_many(&paths, &AtomicBool::new(cancelled));

        assert_eq!(answers.len(), 3, "one answer for each path");
        for answer in answers {
            assert_eq!(answer.expect_err("refused").kind(), kind, "cancelled: {cancelled}");
        }
    }
}

#[test]
fn display_shows_the_path() {
    assert_eq!(path("/a/b").to_string(), "/a/b");
}
