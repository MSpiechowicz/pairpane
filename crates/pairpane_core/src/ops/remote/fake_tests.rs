//! The server of the tests itself: what it does for a rename, a removal and a new folder, and the switches that make it
//! misbehave there, because the tests of a deletion and of a rename lean on all of them.

use std::fs;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::model::{OpKind, OpsEvent};
use crate::vfs::{RemoteFs, RemotePath};

use super::super::testing::Rig;
use super::testing::{Fake, remove};

fn path(text: &str) -> RemotePath {
    RemotePath::new(text).expect("path")
}

fn rename(server: &Fake, from: &str, to: &str) -> io::Result<()> {
    server.rename(&path(from), &path(to))
}

#[test]
fn a_rename_moves_a_file_and_a_folder_with_what_is_in_it() {
    let server = Fake::new();
    server.put("a.txt", b"file");
    server.put("dir/inside.txt", b"inside");

    rename(&server, "/a.txt", "/b.txt").expect("file");
    rename(&server, "/dir", "/folder").expect("folder");

    assert_eq!(fs::read(server.at("b.txt")).expect("file"), b"file");
    assert_eq!(fs::read(server.at("folder/inside.txt")).expect("inside"), b"inside");
    assert!(!server.at("a.txt").exists() && !server.at("dir").exists());
    assert_eq!(server.renames(), 2);
}

#[test]
fn a_rename_never_replaces_anything_unless_the_server_is_one_that_does() {
    let server = Fake::new();
    server.put("a.txt", b"a");
    server.put("b.txt", b"b");
    server.put("one/x", b"x");
    fs::create_dir(server.at("empty")).expect("folder");
    fs::create_dir(server.at("two")).expect("folder");

    for (from, to) in [
        ("/a.txt", "/b.txt"),
        ("/a.txt", "/empty"),
        ("/one", "/empty"),
        ("/one", "/b.txt"),
    ] {
        let error = rename(&server, from, to).expect_err("something is there");

        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists, "{from} to {to}");
    }

    assert_eq!(fs::read(server.at("a.txt")).expect("a"), b"a");
    assert_eq!(fs::read(server.at("b.txt")).expect("b"), b"b");
    assert!(server.at("one/x").exists());
    assert_eq!(
        rename(&server, "/missing", "/nowhere").expect_err("gone").kind(),
        io::ErrorKind::NotFound
    );

    server.switch(|switches| switches.replacing_rename = true);
    rename(&server, "/a.txt", "/b.txt").expect("a server that replaces");

    assert_eq!(fs::read(server.at("b.txt")).expect("b"), b"a");
}

#[cfg(unix)]
#[test]
fn a_rename_of_a_link_is_the_link_and_nothing_a_link_leads_to_is_a_new_name() {
    use std::os::unix::fs::symlink;

    let server = Fake::new();
    server.put("target.txt", b"target");
    server.put("folder/x", b"x");
    symlink("target.txt", server.at("link")).expect("link");
    symlink("folder", server.at("folder-link")).expect("link");
    symlink("nowhere", server.at("dangling")).expect("link");

    rename(&server, "/link", "/renamed").expect("a link");
    rename(&server, "/folder-link", "/renamed-folder").expect("a link to a folder");

    assert_eq!(
        fs::read_link(server.at("renamed")).expect("link").to_str(),
        Some("target.txt")
    );
    assert_eq!(fs::read(server.at("target.txt")).expect("target"), b"target");
    assert!(
        fs::symlink_metadata(server.at("renamed-folder"))
            .expect("link")
            .is_symlink()
    );
    assert!(server.at("folder/x").exists());

    // Not even a link that leads nowhere is a free name, for a file, a folder or a link.
    for from in ["/target.txt", "/folder", "/renamed"] {
        let error = rename(&server, from, "/dangling").expect_err("something is there");

        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists, "{from}");
    }

    assert_eq!(
        fs::read_link(server.at("dangling")).expect("link").to_str(),
        Some("nowhere")
    );
}

#[test]
fn the_server_counts_the_removals_and_the_folders_it_is_asked_for_even_when_it_refuses() {
    let server = Fake::new();
    server.put("dir/a", b"a");
    server.put("b", b"b");

    server.make_dir(&path("/new"), 0o755).expect("folder");
    assert_eq!(
        server.make_dir(&path("/new"), 0o755).expect_err("taken").kind(),
        io::ErrorKind::AlreadyExists
    );
    assert_eq!(server.mkdirs(), 2);

    server.remove_file(&path("/dir/a")).expect("file");
    server.remove_dir(&path("/dir")).expect("folder");
    assert!(server.remove_file(&path("/b/none")).is_err());
    assert_eq!((server.removes(), server.rmdirs()), (2, 1));
}

#[test]
fn a_folder_removal_can_fail_alone_and_a_removal_can_fail_with_a_kind_once_each() {
    let server = Fake::new();
    server.put("dir/a", b"a");
    server.put("b", b"b");
    server.put("c", b"c");

    server.switch(|switches| switches.fail_remove_dir = true);
    server.remove_file(&path("/dir/a")).expect("a file is removed");
    assert!(server.remove_dir(&path("/dir")).is_err());
    assert!(server.at("dir").exists());
    server.switch(|switches| switches.fail_remove_dir = false);

    server.switch(|switches| {
        switches.remove_errors.extend([Some(io::ErrorKind::TimedOut), None]);
    });
    assert_eq!(
        server.remove_file(&path("/b")).expect_err("lost").kind(),
        io::ErrorKind::TimedOut
    );
    assert!(server.at("b").exists());
    server.remove_file(&path("/c")).expect("that one works");
    server.remove_dir(&path("/dir")).expect("and the queue is empty");
}

#[test]
fn a_hook_runs_once_right_before_the_nth_removal_of_a_file_or_a_folder() {
    let server = Fake::new();
    server.put("dir/a", b"a");
    let seen = Arc::new(AtomicUsize::new(0));
    let (at, log) = (server.at("dir/a"), Arc::clone(&seen));

    server.switch(|switches| {
        switches.at_remove = Some((
            2,
            Arc::new(move || {
                // The file was removed by the first call, and the hook runs before the second: the folder is empty.
                log.store(usize::from(!at.exists()), Ordering::SeqCst);
            }),
        ));
    });

    server.remove_file(&path("/dir/a")).expect("file");
    assert_eq!(seen.load(Ordering::SeqCst), 0, "not before the first");
    server.remove_dir(&path("/dir")).expect("folder");
    assert_eq!(seen.load(Ordering::SeqCst), 1);

    server.put("again/b", b"b");
    seen.store(7, Ordering::SeqCst);
    server.remove_file(&path("/again/b")).expect("file");
    assert_eq!(seen.load(Ordering::SeqCst), 7, "it ran once");
}

#[test]
fn a_deletion_request_is_a_job_of_the_engine_that_ends_exactly_once() {
    let server = Fake::new();
    server.put("a.txt", b"a");
    let mut rig = Rig::new();

    let job = rig.start(remove(&server, "/", &["a.txt"]));
    let ended = rig.wait_ended(job);

    assert_eq!(rig.ended_count(job), 1, "{:?}", ended.outcome);
    assert!(rig.seen.iter().any(
        |event| matches!(event, OpsEvent::Added { job: view } if view.kind == OpKind::Delete && view.to.is_empty())
    ));
}
