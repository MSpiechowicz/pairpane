//! (Unix only: they swap folders for symbolic links.)
//!
//! An upload that sees the folder of the server swapped, before it writes to it or after, ends the job there: each further
//! write would be another chance for the swap to win the race between the check and the server's call. What was put in place
//! stays, nothing more is written, and what is on this computer is kept, even when the folder is put right again before the
//! next check.

use std::sync::Arc;

use pretty_assertions::assert_eq;

use crate::model::{Answer, OpKind};
use crate::vfs::RemotePath;

use super::super::Request;
use super::super::testing::{Rig, put, read, temp, tree};
use super::down_swap_stop_tests::{counted, put_back};
use super::down_swap_tests::{swap_for_victim, with_victim};
use super::testing::{Fake, answered, assert_stopped, failure, said};
use super::up_swap_tests::{COPY_STOPPED, FOLDER_CHANGED, WENT_ELSEWHERE};

/// The upload of `names` of `local` into `/sub` of the server `inner`, which swaps the folder `sub` for a link to `victim`
/// when it is asked for the batch of looks `swapped` (see [`counted`]) and puts it back at the next.
fn upload_to_sub(
    kind: OpKind,
    (server, swapped): (&Arc<Fake>, usize),
    local: &std::path::Path,
    names: &[&str],
) -> Request {
    let (swap, restore) = (swap_for_victim(server, "sub"), put_back(server.at(""), "sub"));
    let act = move |batch: usize| {
        if batch == swapped {
            swap();
        } else if batch == swapped + 1 {
            restore();
        }
    };

    Request::upload(
        kind,
        local.to_owned(),
        names.iter().map(|name| (*name).to_owned()).collect(),
        counted(server, act, None),
        RemotePath::new("/sub").expect("path"),
        false,
    )
}

/// A folder of this computer with the files `a.txt`, `b.txt` and `c.txt`.
fn three_files() -> tempfile::TempDir {
    let local = temp();

    for name in ["a.txt", "b.txt", "c.txt"] {
        put(local.path(), name, b"new");
    }

    local
}

#[test]
fn a_swap_seen_right_before_a_file_is_put_in_place_ends_the_job_with_nothing_more_written() {
    let server = with_victim();
    let local = three_files();

    // The first check is swapped, the next one is as it was (the folder is put back before it).
    let request = upload_to_sub(OpKind::Copy, (&server, 1), local.path(), &["a.txt", "b.txt", "c.txt"]);

    let ended = Rig::new().run(request);

    assert_stopped(&ended, COPY_STOPPED, &[FOLDER_CHANGED]);
    assert_eq!(
        tree(&server.at("victim")),
        ["s.txt"],
        "nothing was put where the link leads"
    );
    for name in ["a.txt", "b.txt", "c.txt"] {
        assert!(!server.at("sub.real").join(name).exists(), "{name} was put in place");
    }
}

#[test]
fn a_swap_seen_right_before_a_folder_is_made_ends_the_job_with_nothing_more_made() {
    let server = with_victim();
    let local = temp();
    put(local.path(), "d/n.txt", b"new");
    put(local.path(), "e/n.txt", b"new");

    let request = upload_to_sub(OpKind::Copy, (&server, 1), local.path(), &["d", "e"]);

    let ended = Rig::new().run(request);

    assert_stopped(&ended, COPY_STOPPED, &[FOLDER_CHANGED]);
    assert_eq!(
        tree(&server.at("victim")),
        ["s.txt"],
        "no folder was made where the link leads"
    );
    for name in ["d", "e"] {
        assert!(!server.at("sub.real").join(name).exists(), "{name} was made");
    }
}

#[test]
fn a_swap_seen_only_after_a_file_was_put_in_place_ends_the_job_and_keeps_every_original() {
    let server = with_victim();
    let local = three_files();

    // The check right before the first file is as it was, and the one right after it is swapped.
    let request = upload_to_sub(OpKind::Move, (&server, 2), local.path(), &["a.txt", "b.txt", "c.txt"]);

    let ended = Rig::new().run(request);

    assert_stopped(&ended, COPY_STOPPED, &[WENT_ELSEWHERE]);
    assert_eq!(
        read(&server.at("sub.real/a.txt")),
        b"new",
        "it is in the folder where it was put"
    );
    assert!(!server.at("sub.real/b.txt").exists() && !server.at("sub.real/c.txt").exists());
    assert_eq!(tree(&server.at("victim")), ["s.txt"]);
    assert_eq!(tree(local.path()), ["a.txt", "b.txt", "c.txt"], "every original stays");
}

#[test]
fn a_swap_seen_after_the_old_file_was_set_aside_ends_the_job_with_nothing_more_written() {
    let server = with_victim();
    let local = temp();
    put(local.path(), "s.txt", b"new");
    put(local.path(), "t.txt", b"new");

    // The check right before the old file is set aside is as it was, and the one right after is swapped.
    let request = upload_to_sub(OpKind::Copy, (&server, 2), local.path(), &["s.txt", "t.txt"]);

    let (_, ended) = answered(&mut Rig::new(), request, Answer::Overwrite);

    assert_eq!(failure(&ended), COPY_STOPPED);
    assert_eq!(said(&ended).len(), 1, "{:?}", said(&ended));
    assert!(
        said(&ended)[0].starts_with("The old file stays on the server under a name"),
        "{:?}",
        said(&ended)
    );
    assert_eq!(read(&server.at("victim/s.txt")), b"V", "what the link leads to stays");
    assert!(
        !server.at("sub.real/t.txt").exists(),
        "the next file was not put in place"
    );
}
