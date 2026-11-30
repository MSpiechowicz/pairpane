//! (Unix only: they swap folders for symbolic links.)
//!
//! A move that sees a folder of the server swapped, before a removal or after it, ends the job there: each further removal
//! would be another chance for the swap to win the race between the check and the server's removal. What was copied stays,
//! and nothing more is copied or removed, even when the folder is put right again before the next check.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use pretty_assertions::assert_eq;

use crate::model::OpKind;
use crate::vfs::{RemoteFs, RemotePath};

use super::super::Request;
use super::super::testing::{Rig, long_ago, read, set_times, temp, tree};
use super::down_link_tests::Meddled;
use super::down_swap_tests::swap_for_victim;
use super::testing::{FOLDER_CHANGED, Fake, MOVE_STOPPED, REMOVED_ELSEWHERE, assert_stopped, failure, said};

/// Puts the folder `name` that `swap_for_victim` moved aside back in its place, and the link away.
pub(super) fn put_back(root: PathBuf, name: &'static str) -> Arc<dyn Fn() + Send + Sync> {
    Arc::new(move || {
        let link = root.join(name);

        if fs::symlink_metadata(&link).is_ok_and(|meta| meta.is_symlink()) {
            fs::remove_file(&link).expect("link removed");
            fs::rename(root.join(format!("{name}.real")), link).expect("put back");
        }
    })
}

/// A server with `files` in `sub`, and files of the same names, sizes and times in `victim`; and `sub/d` with `d/x.txt`
/// (and `d/x.txt` in `victim`) for a folder.
fn with_twins(files: &[&str]) -> Arc<Fake> {
    let server = Fake::new();

    for folder in ["sub", "victim"] {
        let content: &[u8] = if folder == "sub" { b"s" } else { b"V" };

        for name in files {
            let path = format!("{folder}/{name}");

            server.put(&path, content);
            set_times(&server.at(&path), long_ago());
        }
    }

    server
}

/// `inner` as a server that gives every batch of looks the job asks for (the first is the start of the job, then one right
/// before and one right after each removal, or each change of the server) first to `act`, with its number from 0.
/// `removing` runs right before the server is asked to remove a file.
pub(super) fn counted(
    inner: &Arc<Fake>,
    act: impl Fn(usize) + Send + Sync + 'static,
    removing: Option<Arc<dyn Fn() + Send + Sync>>,
) -> Arc<Meddled> {
    let batches = AtomicUsize::new(0);

    Meddled::acting(
        inner,
        move |fake, paths, cancel| {
            act(batches.fetch_add(1, Ordering::SeqCst));

            fake.lstat_many(paths, cancel)
        },
        removing,
    )
}

/// The move of `names` from `/sub` of the server `inner` into `local` (see [`counted`]).
fn move_from_sub(
    inner: &Arc<Fake>,
    (names, local): (&[&str], &Path),
    act: impl Fn(usize) + Send + Sync + 'static,
    removing: Option<Arc<dyn Fn() + Send + Sync>>,
) -> Request {
    Request::download(
        OpKind::Move,
        counted(inner, act, removing),
        RemotePath::new("/sub").expect("path"),
        names.iter().map(|name| (*name).to_owned()).collect(),
        local.to_owned(),
        false,
    )
}

#[test]
fn a_swap_seen_right_before_the_removal_of_a_file_ends_the_job_with_nothing_more_removed() {
    let server = with_twins(&["a.txt", "b.txt", "c.txt"]);
    let local = temp();
    let (swap, restore) = (swap_for_victim(&server, "sub"), put_back(server.at(""), "sub"));

    // The first check is swapped, the next one is as it was (the folder is put back before it).
    let act = move |batch: usize| match batch {
        1 => swap(),
        2 => restore(),
        _ => {}
    };

    let ended = Rig::new().run(move_from_sub(
        &server,
        (&["a.txt", "b.txt", "c.txt"], local.path()),
        act,
        None,
    ));

    assert_stopped(&ended, MOVE_STOPPED, &[FOLDER_CHANGED]);
    assert_eq!((server.removes(), server.rmdirs()), (0, 0), "nothing was asked for");
    assert_eq!(tree(&server.at("victim")), ["a.txt", "b.txt", "c.txt"]);
    assert_eq!(read(&server.at("victim/a.txt")), b"V");
    assert_eq!(
        tree(&server.at("sub.real")),
        ["a.txt", "b.txt", "c.txt"],
        "the originals stay"
    );
    assert_eq!(tree(local.path()), ["a.txt"], "no more was copied");
}

#[test]
fn a_swap_seen_right_before_the_removal_of_a_folder_ends_the_job_with_nothing_more_removed() {
    let server = with_twins(&["d/x.txt", "e/y.txt"]);
    let local = temp();
    let (swap, restore) = (swap_for_victim(&server, "sub"), put_back(server.at(""), "sub"));

    // The folder d: its file is removed (batches 1 and 2), and the check before its own removal (3) is swapped.
    let act = move |batch: usize| match batch {
        3 => swap(),
        4 => restore(),
        _ => {}
    };

    let ended = Rig::new().run(move_from_sub(&server, (&["d", "e"], local.path()), act, None));

    assert_stopped(&ended, MOVE_STOPPED, &[FOLDER_CHANGED]);
    assert_eq!(
        (server.removes(), server.rmdirs()),
        (1, 0),
        "only the file that was moved before"
    );
    assert_eq!(tree(&server.at("victim")), ["d/", "d/x.txt", "e/", "e/y.txt"]);
    assert_eq!(
        tree(&server.at("sub.real")),
        ["d/", "e/", "e/y.txt"],
        "the folder is kept, and so is the next"
    );
    assert_eq!(tree(local.path()), ["d/", "d/x.txt"], "no more was copied");
}

#[test]
fn a_swap_seen_only_after_a_removal_ends_the_job_with_at_most_that_removal_elsewhere() {
    let server = with_twins(&["a.txt", "b.txt", "c.txt"]);
    let local = temp();
    let (swap, restore) = (swap_for_victim(&server, "sub"), put_back(server.at(""), "sub"));

    // The server removes each file in the swapped folder; the folder is put back before the check right before the next
    // removal, so that only the check right after a removal ever sees the swap.
    let act = move |batch: usize| {
        if batch % 2 == 1 {
            restore();
        }
    };

    let ended = Rig::new().run(move_from_sub(
        &server,
        (&["a.txt", "b.txt", "c.txt"], local.path()),
        act,
        Some(swap),
    ));

    assert_stopped(&ended, MOVE_STOPPED, &[REMOVED_ELSEWHERE]);
    assert_eq!(server.removes(), 1, "the one removal that went elsewhere");
    assert_eq!(
        tree(&server.at("victim")),
        ["b.txt", "c.txt"],
        "it was removed there, and said so"
    );
    assert_eq!(tree(&server.at("sub.real")), ["a.txt", "b.txt", "c.txt"]);
    assert_eq!(tree(local.path()), ["a.txt"], "no more was copied");
}

#[test]
fn a_swap_seen_only_after_the_removal_of_a_folder_ends_the_job_with_nothing_more_removed() {
    let server = with_twins(&["d/x.txt", "e/y.txt"]);
    let local = temp();
    let (swap, restore) = (swap_for_victim(&server, "sub"), put_back(server.at(""), "sub"));

    // The file of d is removed as it should be (batches 1 and 2), and so is d: the swap is only there for the check right
    // after it (batch 4).
    let act = move |batch: usize| match batch {
        3 => restore(),
        4 => swap(),
        _ => {}
    };

    let ended = Rig::new().run(move_from_sub(&server, (&["d", "e"], local.path()), act, None));

    assert_stopped(&ended, MOVE_STOPPED, &[REMOVED_ELSEWHERE]);
    assert_eq!(
        server.rmdirs(),
        1,
        "the folder that was removed before the swap was seen"
    );
    assert_eq!(
        tree(&server.at("sub.real")),
        ["e/", "e/y.txt"],
        "the next folder is not removed"
    );
    assert_eq!(tree(local.path()), ["d/", "d/x.txt"], "no more was copied");
}

#[test]
fn a_folder_found_swapped_when_the_move_lists_what_is_left_of_it_ends_the_job_with_nothing_more_removed() {
    let server = with_twins(&[]);
    server.put("d/x.txt", b"s");
    server.put("e/y.txt", b"s");
    server.put("victim/v.txt", b"V");
    let local = temp();
    let swap = swap_for_victim(&server, "d");

    // The file of d is removed as it should be (batches 1 and 2). The check right before the removal of d (3) is of the root,
    // which the swap of d does not change: the folder is found a link only when it is looked at to see that it is empty.
    let act = move |batch: usize| {
        if batch == 3 {
            swap();
        }
    };
    let request = Request::download(
        OpKind::Move,
        counted(&server, act, None),
        RemotePath::root(),
        vec!["d".to_owned(), "e".to_owned()],
        local.path().to_owned(),
        false,
    );

    let ended = Rig::new().run(request);

    assert_eq!(failure(&ended), MOVE_STOPPED);
    assert_eq!(said(&ended).len(), 1, "{:?}", said(&ended));
    assert!(
        said(&ended)[0].starts_with("The folder was copied, but what is left in it could not be listed"),
        "{:?}",
        said(&ended)
    );
    assert_eq!(
        (server.removes(), server.rmdirs()),
        (1, 0),
        "only the file that was moved before"
    );
    assert_eq!(read(&server.at("e/y.txt")), b"s", "the next folder is not removed");
    assert_eq!(tree(&server.at("victim")), ["v.txt"]);
    assert_eq!(tree(local.path()), ["d/", "d/x.txt"], "no more was copied");
}

/// The download of `sub` from the root of a server that has `sub/inner` swapped for a link to `victim` by the first look at it
/// (the scan of the job), and put back by the second (the copy).
fn download_with_inner_swapped_while_scanning(kind: OpKind) -> (Arc<Fake>, crate::ops::testing::Ended) {
    let server = with_twins(&[]);
    server.put("sub/a.txt", b"s");
    server.put("sub/inner/x.txt", b"s");
    server.put("victim/v.txt", b"V");
    let local = temp();
    let (swap, restore) = (
        swap_for_victim(&server, "sub/inner"),
        put_back(server.at(""), "sub/inner"),
    );
    let looks = AtomicUsize::new(0);
    let watching = Meddled::watching(
        &server,
        Arc::new(move |path| {
            if path.as_str() == "/sub/inner" {
                match looks.fetch_add(1, Ordering::SeqCst) {
                    0 => swap(),
                    1 => restore(),
                    _ => {}
                }
            }
        }),
    );
    let request = Request::download(
        kind,
        watching,
        RemotePath::root(),
        vec!["sub".to_owned()],
        local.path().to_owned(),
        false,
    );

    (server, Rig::new().run(request))
}

#[test]
fn a_folder_found_swapped_while_a_move_is_counted_ends_the_job_before_anything_is_removed() {
    let (server, ended) = download_with_inner_swapped_while_scanning(OpKind::Move);

    assert_stopped(&ended, MOVE_STOPPED, &["it changed while it was being copied"]);
    assert_eq!(ended.errors[0].path, "sub/inner");
    assert_eq!((server.removes(), server.rmdirs()), (0, 0));
    assert_eq!(read(&server.at("victim/v.txt")), b"V");
}

#[test]
fn a_copy_goes_on_after_a_folder_was_found_swapped_while_it_was_counted() {
    let (server, ended) = download_with_inner_swapped_while_scanning(OpKind::Copy);

    assert_eq!(ended.outcome, crate::model::Outcome::Done);
    assert_eq!(said(&ended), Vec::<String>::new());
    assert_eq!((server.removes(), server.rmdirs()), (0, 0));
}
