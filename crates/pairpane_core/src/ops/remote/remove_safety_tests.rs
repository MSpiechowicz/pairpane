//! (Unix only: they swap folders for symbolic links.)
//!
//! A deletion removes from the folder the walk went to, however the server answers where a folder is: one swapped for a link
//! before a removal is not emptied, and a removal that went to another folder is reported.

use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use pretty_assertions::assert_eq;

use crate::model::Outcome;
use crate::vfs::{RemoteFs, RemotePath};

use super::super::Request;
use super::super::testing::{Rig, read, tree};
use super::down_chain_tests::gate;
use super::down_link_tests::{Meddled, is_given_up_at_the_grace, stalling_after_removal};
use super::down_swap_tests::{swap_for_victim, with_victim};
use super::remove_stop_tests::cancelled_at_gate;
use super::remove_tests::delete;
use super::testing::{Fake, REMOVED_ELSEWHERE, failure, remove, said};

const KEPT: &str = "Kept it: the folder on the server changed while it was being deleted";

pub(super) const STOPPED: &str =
    "Stopped: the folder on the server changed while it was being deleted; nothing more was deleted";

/// A server that answers the looks of the check right before the first removal (the second batch: the first is the start)
/// after `action` is done.
pub(super) fn acting_before_the_check(server: &Arc<Fake>, action: Arc<dyn Fn() + Send + Sync>) -> Arc<Meddled> {
    let batches = AtomicUsize::new(0);

    Meddled::new(server, move |fake, paths, cancel| {
        if batches.fetch_add(1, Ordering::SeqCst) == 1 {
            action();
        }

        fake.lstat_many(paths, cancel)
    })
}

#[test]
fn a_folder_swapped_for_a_link_before_what_is_in_it_is_removed_is_not_emptied() {
    let server = with_victim();

    // The folder is listed as a folder, and is a link by the time the listing reads it.
    server.switch(|switches| switches.at_listing = Some((2, swap_for_victim(&server, "sub"))));

    let ended = delete(&server, &["sub"]);

    assert_eq!(failure(&ended), STOPPED);
    assert_eq!(said(&ended), [KEPT]);
    assert_eq!(read(&server.at("victim/s.txt")), b"V", "what the link leads to stays");
    assert_eq!(read(&server.at("sub.real/s.txt")), b"s", "so does the original");
    assert_eq!((server.removes(), server.rmdirs()), (0, 0));
}

#[test]
fn the_folder_of_the_items_swapped_for_a_link_right_before_the_check_keeps_the_items() {
    let server = with_victim();
    let swapped = acting_before_the_check(&server, swap_for_victim(&server, "sub"));
    let request = Request::remote_delete(
        swapped,
        RemotePath::new("/sub").expect("path"),
        vec!["s.txt".to_owned()],
    );

    let ended = Rig::new().run(request);

    assert_eq!(failure(&ended), STOPPED);
    assert_eq!(said(&ended), [KEPT]);
    assert_eq!(server.removes(), 0, "nothing was asked for");
    assert_eq!(read(&server.at("victim/s.txt")), b"V");
    assert_eq!(read(&server.at("sub.real/s.txt")), b"s");
}

#[test]
fn a_link_the_user_chose_for_the_folder_of_the_items_repointed_before_the_check_keeps_the_items() {
    let server = with_victim();
    let root = server.at("");

    fs::rename(root.join("sub"), root.join("real")).expect("moved");
    std::os::unix::fs::symlink(root.join("real"), root.join("chosen")).expect("link");

    let repoint = {
        let root = root.clone();

        Arc::new(move || {
            fs::remove_file(root.join("chosen")).expect("link removed");
            std::os::unix::fs::symlink(root.join("victim"), root.join("chosen")).expect("repointed");
        })
    };
    let meddled = acting_before_the_check(&server, repoint);
    let request = Request::remote_delete(
        meddled,
        RemotePath::new("/chosen").expect("path"),
        vec!["s.txt".to_owned()],
    );

    let ended = Rig::new().run(request);

    assert_eq!(said(&ended), [KEPT]);
    assert_eq!(read(&server.at("victim/s.txt")), b"V");
    assert_eq!(read(&server.at("real/s.txt")), b"s");
}

#[test]
fn a_link_the_user_chose_for_the_folder_of_the_items_is_deleted_from_where_it_leads() {
    let server = Fake::new();
    server.put("inbox/one.txt", b"1");
    server.put("inbox/folder/two.txt", b"2");
    std::os::unix::fs::symlink("inbox", server.at("chosen")).expect("link");

    let ended = Rig::new().run(remove(&server, "/chosen", &["folder", "one.txt"]));

    assert_eq!(ended.outcome, Outcome::Done);
    assert_eq!(ended.errors.len(), 0, "{:?}", said(&ended));
    assert_eq!(tree(&server.at("")), ["chosen", "inbox/"]);
}

#[test]
fn a_removal_that_went_to_another_folder_is_reported_for_a_file_and_for_a_folder() {
    for (item, victim_item) in [("s.txt", "victim/s.txt"), ("e", "victim/e")] {
        let server = with_victim();
        fs::create_dir(server.at("sub/e")).expect("folder");
        fs::create_dir(server.at("victim/e")).expect("folder");

        // The folder is where it was when it is checked, and is a link by the time the server acts.
        server.switch(|switches| switches.at_remove = Some((1, swap_for_victim(&server, "sub"))));

        let ended = Rig::new().run(remove(&server, "/sub", &[item]));

        assert_eq!(said(&ended), [REMOVED_ELSEWHERE], "{item}");
        assert!(
            !server.at(victim_item).exists(),
            "{item}: it was removed there, and said so"
        );
    }
}

#[test]
fn a_cancel_right_after_a_removal_that_went_to_another_folder_still_reports_it() {
    let server = with_victim();
    let (hook, stopped, go) = gate();

    server.switch(|switches| {
        switches.lexical_realpath = true;
        switches.after_realpath = Some(("/sub".to_owned(), swap_for_victim(&server, "sub")));
        switches.after_remove = Some(hook);
    });
    let mut rig = Rig::new();

    let ended = cancelled_at_gate(&mut rig, remove(&server, "/", &["sub"]), (&stopped, &go));

    assert_eq!(ended.outcome, Outcome::Cancelled);
    assert_eq!(said(&ended), [REMOVED_ELSEWHERE]);
    assert_eq!(ended.errors[0].path, "sub/s.txt");
}

#[test]
fn a_server_that_stalls_the_check_after_a_removal_does_not_hold_a_cancelled_job_beyond_the_grace() {
    let server = Fake::new();
    let removed = Arc::new(AtomicBool::new(false));
    let request = Request::remote_delete(
        stalling_after_removal(&server, &removed),
        RemotePath::root(),
        vec!["a.txt".to_owned()],
    );

    server.put("a.txt", b"a");

    is_given_up_at_the_grace(&server, request, removed);
}

#[test]
fn a_link_on_the_way_to_the_folder_is_refused_by_a_server_that_does_not_resolve_links_and_one_that_cannot_read_them() {
    for (lexical, said) in [
        (
            true,
            "this server does not say where a linked folder really is, so its items cannot be deleted through a link",
        ),
        (
            false,
            "this server cannot tell where a link points, so its items cannot be deleted through one",
        ),
    ] {
        let server = with_victim();
        std::os::unix::fs::symlink(server.at("sub"), server.at("chosen")).expect("link");
        server.switch(|switches| {
            switches.lexical_realpath = lexical;
            switches.no_read_link = !lexical;
        });

        let ended = Rig::new().run(remove(&server, "/chosen", &["s.txt"]));

        assert_eq!(failure(&ended), said, "lexical: {lexical}");
        assert_eq!(server.removes(), 0, "lexical: {lexical}");
        assert_eq!(read(&server.at("sub/s.txt")), b"s", "lexical: {lexical}");
    }
}

/// A server with `s.txt`, `t.txt` and `u.txt` in `sub`, and the same names in `victim`.
fn three_files() -> Arc<Fake> {
    let server = with_victim();

    for name in ["t.txt", "u.txt"] {
        server.put(&format!("sub/{name}"), b"s");
        server.put(&format!("victim/{name}"), b"V");
    }

    server
}

/// A deletion of the three files from `sub` of `fs`.
fn deleting_all(fs: Arc<Meddled>) -> Request {
    Request::remote_delete(
        fs,
        RemotePath::new("/sub").expect("path"),
        ["s.txt", "t.txt", "u.txt"].map(ToOwned::to_owned).into(),
    )
}

#[test]
fn a_swap_seen_before_a_removal_fails_the_job_with_nothing_removed_elsewhere() {
    let server = three_files();
    let swapped = acting_before_the_check(&server, swap_for_victim(&server, "sub"));

    let ended = Rig::new().run(deleting_all(swapped));

    assert_eq!(failure(&ended), STOPPED);
    assert_eq!(
        said(&ended),
        [KEPT],
        "the item is reported, and the others are not even tried"
    );
    assert_eq!(server.removes(), 0);
    assert_eq!(tree(&server.at("victim")), ["s.txt", "t.txt", "u.txt"]);
}

/// A server whose folder `sub` is a link to `victim` from each removal of a file on, until the check after it has looked:
/// every removal then goes to `victim`, and the check before the next one finds `sub` as it was.
fn swapping_at_every_removal(server: &Arc<Fake>) -> Arc<Meddled> {
    let (swap, root) = (swap_for_victim(server, "sub"), server.at(""));
    let swapped = Arc::new(AtomicBool::new(false));
    let restore = {
        let (swapped, root) = (Arc::clone(&swapped), root.clone());

        move || {
            if swapped.swap(false, Ordering::SeqCst) {
                fs::remove_file(root.join("sub")).expect("link removed");
                fs::rename(root.join("sub.real"), root.join("sub")).expect("put back");
            }
        }
    };
    let act = {
        let swapped = Arc::clone(&swapped);

        Arc::new(move || {
            swapped.store(true, Ordering::SeqCst);
            swap();
        })
    };
    // The batch of looks after a removal is answered while the link is there; the next ones find the folder again.
    let after = Arc::new(AtomicBool::new(false));
    let seen = Arc::clone(&after);

    Meddled::acting(
        server,
        move |fake, paths, cancel| {
            let answers = fake.lstat_many(paths, cancel);

            if seen.swap(false, Ordering::SeqCst) {
                restore();
            }

            answers
        },
        Some(Arc::new(move || {
            act();
            after.store(true, Ordering::SeqCst);
        })),
    )
}

#[test]
fn a_swap_seen_only_after_a_removal_fails_the_job_at_once_and_no_more_is_removed_elsewhere() {
    let server = three_files();

    let ended = Rig::new().run(deleting_all(swapping_at_every_removal(&server)));

    assert_eq!(failure(&ended), STOPPED);
    assert_eq!(
        said(&ended),
        [REMOVED_ELSEWHERE],
        "the one that went elsewhere is reported"
    );
    assert_eq!(server.removes(), 1, "no other removal is asked for");
    assert_eq!(
        tree(&server.at("victim")).len(),
        2,
        "one removal went elsewhere, and no more"
    );
    assert_eq!(
        tree(&server.at("sub")),
        ["s.txt", "t.txt", "u.txt"],
        "the folder is as it was"
    );
}

/// A server with the folders `a`, `b` and `c`, each with `x.txt`, and a `victim` folder with the same.
fn three_folders() -> Arc<Fake> {
    let server = Fake::new();

    for folder in ["a", "b", "c", "victim"] {
        server.put(&format!("{folder}/x.txt"), if folder == "victim" { b"V" } else { b"x" });
    }

    server
}

#[test]
fn a_folder_that_is_a_link_when_it_is_listed_fails_the_job_in_the_scan_and_in_the_removal() {
    // The hook runs as the folder `a` is listed, after the folder is looked at: `b` is a link by the time it is looked at. The
    // scan lists the three folders (1 to 3); the removal lists `a` (4), looks into it again (5), and then lists `b`.
    for (listing, removed, phase) in [(1, 0, "scan"), (4, 1, "removal")] {
        let server = three_folders();
        server.switch(|switches| switches.at_listing = Some((listing, swap_for_victim(&server, "b"))));

        let ended = delete(&server, &["a", "b", "c"]);

        assert_eq!(failure(&ended), STOPPED, "{phase}");
        assert_eq!(said(&ended), [KEPT], "{phase}: the folder is reported");
        assert_eq!(ended.errors[0].path, "b", "{phase}");
        assert_eq!(server.removes(), removed, "{phase}: nothing is removed after it");
        assert_eq!(
            read(&server.at("c/x.txt")),
            b"x",
            "{phase}: the folder after it is not touched"
        );
        assert_eq!(
            read(&server.at("victim/x.txt")),
            b"V",
            "{phase}: what the link leads to stays"
        );
    }
}

#[test]
fn a_folder_that_is_a_link_when_it_is_looked_at_again_before_it_is_removed_fails_the_job() {
    let server = three_folders();

    // `d` and the `victim` are empty: the listing of `d` for the removal (the third: the scan lists `d` and `c`) is empty either
    // way, and `d` is a link by the time it is looked at for what is left.
    fs::remove_file(server.at("victim/x.txt")).expect("emptied");
    fs::create_dir(server.at("d")).expect("folder");
    server.switch(|switches| switches.at_listing = Some((3, swap_for_victim(&server, "d"))));

    let ended = delete(&server, &["d", "c"]);

    assert_eq!(failure(&ended), STOPPED);
    assert_eq!(said(&ended), [KEPT]);
    assert_eq!(
        (server.removes(), server.rmdirs()),
        (0, 0),
        "nothing is removed after it"
    );
    assert_eq!(read(&server.at("c/x.txt")), b"x", "the folder after it is not touched");
    assert!(server.at("victim").is_dir(), "what the link leads to stays");
}
