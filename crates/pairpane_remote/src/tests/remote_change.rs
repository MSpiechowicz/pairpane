//! What renaming, making folders and deleting need of a server, through a [`Pool`](crate::Pool) against the in-process
//! server: `rename_on_server` and `make_server_folders` of `pairpane_core` over real SFTP, and a delete job through the
//! engine. Whatever goes wrong, nothing is asked twice, and no word says where the server is.

use std::fs;
use std::io::ErrorKind;
use std::sync::atomic::Ordering;
use std::time::Duration;

use pairpane_core::model::Outcome;
use pairpane_core::ops::{make_server_folders, rename_on_server};
use pretty_assertions::assert_eq;

use super::browse::connected;
use super::down_rig::{Rig, tree, wait_until};
use super::up_rig::{mode_of, on_disk};
use super::{assert_fixed, path};
use crate::test_server::Settings;

const TAKEN: &str = "An item with that name already exists.";
const GONE: &str = "This item or its folder no longer exists.";

/// A server that never answers a request for `stalled`.
fn stalling(stalled: &str) -> Settings {
    Settings {
        stalled: vec![stalled.to_owned()],
        ..Settings::default()
    }
}

#[test]
fn a_file_and_a_folder_with_what_is_in_it_are_renamed_once_each() {
    let (h, fs) = connected(Settings::default());

    h.server.put("up/a.txt", b"file");
    h.server.put("up/dir/inner.txt", b"inside");

    rename_on_server(&*fs, &path("/up"), "a.txt", "b.txt").expect("a file");
    rename_on_server(&*fs, &path("/up"), "dir", "folder").expect("a folder");

    assert_eq!(fs::read(on_disk(&h, "up/b.txt")).expect("file"), b"file");
    assert_eq!(fs::read(on_disk(&h, "up/folder/inner.txt")).expect("inside"), b"inside");
    assert_eq!(tree(&on_disk(&h, "up")), ["b.txt", "folder/", "folder/inner.txt"]);
    assert_eq!(h.server.counts.renames.load(Ordering::Relaxed), 2);
}

#[test]
fn a_taken_name_is_refused_without_a_rename_being_asked() {
    let (h, fs) = connected(Settings::default());

    h.server.put("up/a", b"a");
    h.server.put("up/b", b"b");
    fs::create_dir_all(on_disk(&h, "up/folder/inner")).expect("folder");

    for (from, to) in [("a", "b"), ("a", "folder"), ("folder", "b"), ("folder", "folder")] {
        let error = rename_on_server(&*fs, &path("/up"), from, to).expect_err("taken");

        assert_eq!(error.kind(), ErrorKind::AlreadyExists, "{from} onto {to}");
        assert_eq!(error.to_string(), TAKEN, "{from} onto {to}");
        assert_fixed(&error, h.server.addr);
    }

    assert_eq!(h.server.counts.renames.load(Ordering::Relaxed), 0);
    assert_eq!(tree(&on_disk(&h, "up")), ["a", "b", "folder/", "folder/inner/"]);
}

#[test]
fn an_item_that_is_gone_is_said_so_in_fixed_words_and_the_folder_may_be_gone_too() {
    let (h, fs) = connected(Settings::default());

    h.server.put("up/keep", b"x");

    for dir in ["/up", "/nowhere"] {
        let error = rename_on_server(&*fs, &path(dir), "missing", "new").expect_err("gone");

        assert_eq!(error.kind(), ErrorKind::NotFound, "{dir}");
        assert_eq!(error.to_string(), GONE, "{dir}");
        assert_fixed(&error, h.server.addr);
    }

    assert_eq!(tree(&on_disk(&h, "up")), ["keep"]);
}

#[test]
fn nested_folders_are_made_one_inside_the_other_with_the_mode_and_reused_on_the_way() {
    let (h, fs) = connected(Settings::default());

    h.server.put("up/keep", b"x");

    let first = make_server_folders(&*fs, &path("/up"), "a/b/c").expect("made");

    assert_eq!(first, "a");
    assert_eq!(tree(&on_disk(&h, "up")), ["a/", "a/b/", "a/b/c/", "keep"]);
    assert_eq!(h.server.counts.mkdirs.load(Ordering::Relaxed), 3);

    // The mode is 0o755, less what the server's own mask takes off.
    for folder in ["up/a", "up/a/b", "up/a/b/c"] {
        let mode = mode_of(&h, folder);

        assert!(
            mode == 0 || (mode & 0o700 == 0o700 && mode & !0o755 == 0),
            "{folder}: {mode:o}"
        );
    }

    // Folders that are there are used, and only the missing ones are made.
    assert_eq!(make_server_folders(&*fs, &path("/up"), "a/b/d/e").expect("made"), "a");
    assert_eq!(h.server.counts.mkdirs.load(Ordering::Relaxed), 5);

    let error = make_server_folders(&*fs, &path("/up"), "a/b/c").expect_err("the last one is there");

    assert_eq!(error.kind(), ErrorKind::AlreadyExists);
    assert_eq!(error.to_string(), TAKEN);
    assert_eq!(h.server.counts.mkdirs.load(Ordering::Relaxed), 5, "nothing was asked");

    let error = make_server_folders(&*fs, &path("/up"), "keep/inside").expect_err("a file on the way");

    assert_eq!(error.kind(), ErrorKind::InvalidInput);
    assert_eq!(h.server.counts.mkdirs.load(Ordering::Relaxed), 5);
}

#[test]
fn a_delete_job_removes_folders_after_what_is_in_them_and_leaves_what_it_was_not_given() {
    let mut rig = Rig::new(Settings::default());

    for name in [
        "data/tree/a.txt",
        "data/tree/deep/b.bin",
        "data/tree/deep/deeper/c",
        "data/single.txt",
    ] {
        rig.h.server.put(name, b"x");
    }
    fs::create_dir_all(rig.on_server("data/tree/empty")).expect("empty folder");
    rig.h.server.put("data/other/keep.txt", b"keep");

    let ended = rig.delete("/data", &["tree", "single.txt"]);

    assert_eq!(ended.outcome, Outcome::Done);
    assert_eq!(ended.errors.len(), 0, "{:?}", ended.errors);
    assert_eq!(tree(&rig.on_server("data")), ["other/", "other/keep.txt"]);

    let counts = &rig.h.server.counts;

    // Four files, and the folders tree, deep, deeper and empty (REMOVE and RMDIR both count in `removes`).
    assert_eq!(counts.rmdirs.load(Ordering::Relaxed), 4);
    assert_eq!(counts.removes.load(Ordering::Relaxed), 4 + 4);
    rig.no_handles_left();
}

#[test]
fn a_cancel_ends_a_delete_that_is_listing_a_slow_folder_and_nothing_is_removed() {
    let mut rig = Rig::new(Settings {
        page_size: 1,
        page_delay: Duration::from_millis(60),
        ..Settings::default()
    });

    for number in 0..40 {
        rig.h.server.put(&format!("data/dir/file{number}"), b"x");
    }

    let job = rig.start(rig.delete_request("/data", &["dir"]));

    wait_until("the listing", || rig.h.server.counts.pages.load(Ordering::Relaxed) >= 3);
    rig.cancel_promptly(job);

    assert_eq!(rig.h.server.counts.removes.load(Ordering::Relaxed), 0);
    assert!(
        rig.h.server.counts.pages.load(Ordering::Relaxed) < 40,
        "the listing stopped"
    );
    assert_eq!(tree(&rig.on_server("data/dir")).len(), 40);
    rig.no_handles_left();
}

#[test]
fn a_connection_lost_in_the_middle_of_a_delete_fails_it_and_nothing_more_is_asked() {
    let mut rig = Rig::new(stalling("/data/b"));

    for name in ["a", "b", "c", "d", "e"] {
        rig.h.server.put(&format!("data/{name}"), b"x");
    }

    let job = rig.start(rig.delete_request("/data", &["a", "b", "c", "d", "e"]));

    // `a` is gone, and the removal of `b` is on its way and not answered.
    wait_until("the second removal", || {
        rig.h.server.counts.removes.load(Ordering::Relaxed) >= 2
    });

    let asked_before = rig.h.server.counts.removes.load(Ordering::Relaxed);

    rig.h.server.refuse_new_connections();
    rig.h.server.drop_connections();

    let ended = rig.ended(job);

    assert!(matches!(ended.outcome, Outcome::Failed { .. }), "{ended:?}");
    assert_eq!(rig.h.server.counts.removes.load(Ordering::Relaxed), asked_before);
    assert_eq!(tree(&rig.on_server("data")), ["b", "c", "d", "e"]);
    assert_fixed(&std::io::Error::other(ended.failure()), rig.h.server.addr);
    rig.no_handles_left();
}

#[test]
fn a_rename_that_met_a_lost_connection_is_asked_once_and_says_it_may_or_may_not_be_done() {
    let (h, fs) = connected(stalling("/up/a"));

    h.server.put("up/a", b"x");

    let renaming = {
        let fs = std::sync::Arc::clone(&fs);

        std::thread::spawn(move || rename_on_server(&*fs, &path("/up"), "a", "b"))
    };

    wait_until("the rename", || h.server.counts.renames.load(Ordering::Relaxed) >= 1);
    h.server.drop_connections();

    let error = renaming.join().expect("joined").expect_err("lost");

    assert_eq!(error.kind(), ErrorKind::ConnectionAborted);
    assert_eq!(
        error.to_string(),
        "The server did not answer: the item may or may not have been renamed"
    );
    assert_fixed(&error, h.server.addr);
    assert_eq!(h.server.counts.renames.load(Ordering::Relaxed), 1, "not asked again");
    assert_eq!(
        h.server.counts.connections.load(Ordering::Relaxed),
        1,
        "no new connection for it"
    );
}

/// What links change: nothing is done through one.
#[cfg(unix)]
pub(super) mod links {
    use std::fs;
    use std::io::ErrorKind;
    use std::os::unix::fs::symlink;
    use std::sync::atomic::Ordering;

    use pairpane_core::model::Outcome;
    use pairpane_core::ops::{make_server_folders, rename_on_server};
    use pretty_assertions::assert_eq;

    use super::super::Harness;
    use super::super::browse::connected;
    use super::super::down_rig::{Ended, Rig, tree};
    use super::super::path;
    use super::super::up_rig::on_disk;
    use super::TAKEN;
    use crate::test_server::Settings;

    #[test]
    fn a_link_is_renamed_as_the_link_and_what_it_leads_to_is_not_touched() {
        let (h, fs) = connected(Settings::default());

        h.server.put("up/target.txt", b"target");
        h.server.put("outside/inner.txt", b"inner");
        symlink("target.txt", on_disk(&h, "up/file-link")).expect("link");
        symlink("../outside", on_disk(&h, "up/dir-link")).expect("link");
        symlink("nowhere", on_disk(&h, "up/dangling")).expect("link");

        for (from, to) in [
            ("file-link", "file-moved"),
            ("dir-link", "dir-moved"),
            ("dangling", "dangling-moved"),
        ] {
            rename_on_server(&*fs, &path("/up"), from, to).expect("renamed");

            assert!(fs::symlink_metadata(on_disk(&h, &format!("up/{to}"))).is_ok_and(|m| m.is_symlink()));
            assert!(
                fs::symlink_metadata(on_disk(&h, &format!("up/{from}"))).is_err(),
                "{from} is gone"
            );
        }

        assert_eq!(
            fs::read_link(on_disk(&h, "up/file-moved")).expect("link"),
            std::path::Path::new("target.txt")
        );
        assert_eq!(
            fs::read_link(on_disk(&h, "up/dir-moved")).expect("link"),
            std::path::Path::new("../outside")
        );
        assert_eq!(fs::read(on_disk(&h, "up/target.txt")).expect("target"), b"target");
        assert_eq!(tree(&on_disk(&h, "outside")), ["inner.txt"]);
        assert_eq!(h.server.counts.renames.load(Ordering::Relaxed), 3);
    }

    #[test]
    fn a_link_that_leads_nowhere_at_the_new_name_refuses_the_rename_without_a_call() {
        let (h, fs) = connected(Settings::default());

        h.server.put("up/file", b"x");
        fs::create_dir(on_disk(&h, "up/folder")).expect("folder");
        symlink("target", on_disk(&h, "up/link")).expect("link");
        symlink("nowhere", on_disk(&h, "up/dangling")).expect("link");

        for from in ["file", "folder", "link"] {
            let error = rename_on_server(&*fs, &path("/up"), from, "dangling").expect_err("taken");

            assert_eq!(error.kind(), ErrorKind::AlreadyExists, "{from}");
            assert_eq!(error.to_string(), TAKEN, "{from}");
        }

        assert_eq!(h.server.counts.renames.load(Ordering::Relaxed), 0);
        assert_eq!(
            fs::read_link(on_disk(&h, "up/dangling")).expect("link"),
            std::path::Path::new("nowhere")
        );
        assert!(!on_disk(&h, "up/nowhere").exists());
        assert!(!on_disk(&h, "up/target").exists());
    }

    #[test]
    fn the_server_renames_a_link_as_the_link_and_never_onto_a_link_that_leads_nowhere() {
        let (h, fs) = connected(Settings::default());

        h.server.put("up/target.txt", b"target");
        fs::create_dir(on_disk(&h, "up/folder")).expect("folder");
        symlink("target.txt", on_disk(&h, "up/link")).expect("link");
        symlink("nowhere", on_disk(&h, "up/dangling")).expect("link");

        for from in ["folder", "link"] {
            let error = fs
                .rename(&path(&format!("/up/{from}")), &path("/up/dangling"))
                .expect_err("taken");

            assert_eq!(error.kind(), ErrorKind::AlreadyExists, "{from}");
        }

        assert_eq!(
            fs::read_link(on_disk(&h, "up/dangling")).expect("link"),
            std::path::Path::new("nowhere")
        );
        assert!(on_disk(&h, "up/folder").is_dir());

        fs.rename(&path("/up/link"), &path("/up/moved")).expect("renamed");

        assert_eq!(
            fs::read_link(on_disk(&h, "up/moved")).expect("link"),
            std::path::Path::new("target.txt")
        );
        assert!(fs::symlink_metadata(on_disk(&h, "up/link")).is_err());
        assert_eq!(fs::read(on_disk(&h, "up/target.txt")).expect("target"), b"target");
        assert!(!on_disk(&h, "up/nowhere").exists());
    }

    #[test]
    fn a_link_or_a_file_on_the_way_of_new_folders_is_refused_and_nothing_is_made_through_it() {
        let (h, fs) = connected(Settings::default());

        h.server.put("up/keep", b"x");
        fs::create_dir(on_disk(&h, "elsewhere")).expect("folder");
        symlink("../elsewhere", on_disk(&h, "up/link")).expect("link");

        let error = make_server_folders(&*fs, &path("/up"), "link/inside").expect_err("a link on the way");

        assert_eq!(error.kind(), ErrorKind::InvalidInput);

        let error = make_server_folders(&*fs, &path("/up"), "link").expect_err("a link is a name that is taken");

        assert_eq!(error.kind(), ErrorKind::AlreadyExists);
        assert_eq!(h.server.counts.mkdirs.load(Ordering::Relaxed), 0);
        assert_eq!(tree(&on_disk(&h, "elsewhere")), Vec::<String>::new());
    }

    /// A file `up/target.txt`, a link `up/link` to it and a link `up/dangling` to what is not there.
    pub(in super::super) fn put_file_links(h: &Harness) {
        h.server.put("up/target.txt", b"target");
        symlink("target.txt", on_disk(h, "up/link")).expect("link");
        symlink("nowhere", on_disk(h, "up/dangling")).expect("link");
    }

    /// A folder `data` with a tree that has links to what is outside it (a folder, a file, nothing), a link to the folder
    /// above it, and a link of its own to the folder, with the real files they lead to.
    pub(in super::super) fn put_linked_tree(rig: &Rig) {
        rig.h.server.put("outside/secret.txt", b"secret");
        rig.h.server.put("outside/deep/x", b"x");
        rig.h.server.put("target.txt", b"target");
        rig.h.server.put("data/tree/real.txt", b"real");
        symlink("../../outside", rig.on_server("data/tree/dir-link")).expect("link");
        symlink("../../target.txt", rig.on_server("data/tree/file-link")).expect("link");
        symlink("nowhere", rig.on_server("data/tree/dangling")).expect("link");
        symlink("../outside", rig.on_server("data/top-link")).expect("link");
    }

    /// The job ended without a word, `data` is empty, and what the links led to is as it was.
    pub(in super::super) fn assert_only_links_went(rig: &Rig, ended: &Ended) {
        assert_eq!(ended.outcome, Outcome::Done);
        assert_eq!(ended.errors.len(), 0, "{:?}", ended.errors);
        assert_eq!(tree(&rig.on_server("data")), Vec::<String>::new());
        assert_eq!(tree(&rig.on_server("outside")), ["deep/", "deep/x", "secret.txt"]);
        assert_eq!(fs::read(rig.on_server("target.txt")).expect("target"), b"target");
        assert_eq!(
            fs::read(rig.on_server("outside/secret.txt")).expect("secret"),
            b"secret"
        );
    }

    #[test]
    fn a_delete_removes_links_as_links_and_what_they_lead_to_outside_is_untouched() {
        let mut rig = Rig::new(Settings::default());

        put_linked_tree(&rig);
        symlink("..", rig.on_server("data/tree/up")).expect("link");

        let ended = rig.delete("/data", &["tree", "top-link"]);

        assert_only_links_went(&rig, &ended);
        assert_eq!(
            rig.h.server.counts.rmdirs.load(Ordering::Relaxed),
            1,
            "only the folder tree"
        );
        rig.no_handles_left();
    }
}
