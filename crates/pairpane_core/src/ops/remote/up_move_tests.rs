//! A move to a server: the original is removed only once its copy is whole on the server and it is seen unchanged; anything
//! that cannot be told keeps it.

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use pretty_assertions::assert_eq;

use crate::model::{Answer, OpKind, Outcome};

use super::super::testing::{Rig, has_no_partial_files, long_ago, pattern, put, read, set_times, temp, tree};
use super::testing::{Fake, answered, said, send, upload};

const KEPT: &str = "Kept the original: it changed while it was being moved";

/// A folder of this computer with the file `a.txt`, and an empty server.
fn one_file() -> (Arc<Fake>, tempfile::TempDir) {
    let local = temp();
    put(local.path(), "a.txt", b"original");

    (Fake::new(), local)
}

/// Makes the server run `change` once right after the first rename took effect: the file is on the server by then, and
/// the move has yet to remove the original.
fn after_rename(server: &Fake, change: impl Fn() + Send + Sync + 'static) {
    server.switch(|switches| switches.after_rename = Some(Arc::new(change)));
}

#[test]
fn a_moved_tree_leaves_this_computer_empty_and_lands_whole_and_every_file_is_flushed() {
    let local = temp();
    put(local.path(), "docs/a.txt", b"alpha");
    put(local.path(), "docs/deep/b.bin", &pattern(300_000));
    put(local.path(), "c.txt", b"c");
    let server = Fake::new();

    let ended = send(&mut Rig::new(), OpKind::Move, &server, local.path(), &["docs", "c.txt"]);

    assert_eq!(ended.outcome, Outcome::Done);
    assert_eq!(ended.errors.len(), 0, "{:?}", said(&ended));
    assert_eq!(read(&server.at("docs/deep/b.bin")), pattern(300_000));
    assert_eq!(
        tree(local.path()),
        Vec::<String>::new(),
        "the files and the folders are gone"
    );
    assert_eq!(server.syncs(), 3);
    assert_eq!(server.writers(), 0);
}

#[test]
fn a_copy_asks_for_no_flush() {
    let (server, local) = one_file();

    send(&mut Rig::new(), OpKind::Copy, &server, local.path(), &["a.txt"]);

    assert_eq!(server.syncs(), 0);
    assert_eq!(tree(local.path()), ["a.txt"]);
}

#[test]
fn a_server_that_cannot_flush_still_takes_a_move() {
    let (server, local) = one_file();
    server.switch(|switches| switches.no_fsync = true);

    let ended = send(&mut Rig::new(), OpKind::Move, &server, local.path(), &["a.txt"]);

    assert_eq!(ended.errors.len(), 0, "{:?}", said(&ended));
    assert_eq!(read(&server.at("a.txt")), b"original");
    assert_eq!(tree(local.path()), Vec::<String>::new());
}

#[test]
fn a_server_that_takes_no_mode_or_time_has_the_file_and_the_move_goes_on() {
    let (server, local) = one_file();
    server.switch(|switches| switches.refuse_setstat = true);

    let ended = send(&mut Rig::new(), OpKind::Move, &server, local.path(), &["a.txt"]);

    assert_eq!(
        said(&ended),
        ["It was copied, but the server did not take its permissions or time"]
    );
    assert_eq!(read(&server.at("a.txt")), b"original");
    assert_eq!(tree(local.path()), Vec::<String>::new());
}

#[test]
fn a_file_that_was_not_put_there_stays_here_and_so_does_its_folder() {
    let local = temp();
    put(local.path(), "d/taken.txt", b"mine");
    put(local.path(), "d/free.txt", b"free");
    let server = Fake::new();
    server.put("d/taken.txt", b"theirs");
    let request = upload(OpKind::Move, &server, "/", local.path(), &["d"]);

    let (_, ended) = answered(&mut Rig::new(), request, Answer::Skip);

    assert_eq!((ended.skipped, ended.errors.len()), (1, 0));
    assert_eq!(tree(local.path()), ["d/", "d/taken.txt"]);
    assert_eq!(read(&server.at("d/taken.txt")), b"theirs");
    assert_eq!(read(&server.at("d/free.txt")), b"free");
}

#[cfg(unix)]
#[test]
fn a_folder_with_a_link_in_it_is_not_removed() {
    let local = temp();
    put(local.path(), "d/a.txt", b"a");
    std::os::unix::fs::symlink("a.txt", local.path().join("d/link")).expect("link");
    let server = Fake::new();

    let ended = send(&mut Rig::new(), OpKind::Move, &server, local.path(), &["d"]);

    assert_eq!((ended.skipped, ended.errors.len()), (1, 0));
    assert_eq!(tree(local.path()), ["d/", "d/link"]);
    assert_eq!(tree(&server.at("")), ["d/", "d/a.txt"]);
}

#[test]
fn a_file_the_server_could_not_finish_keeps_its_original() {
    let (server, local) = one_file();
    server.switch(|switches| switches.fail_finish = Some(std::io::ErrorKind::PermissionDenied));

    let ended = send(&mut Rig::new(), OpKind::Move, &server, local.path(), &["a.txt"]);

    assert_eq!(ended.outcome, Outcome::Done);
    assert_eq!(said(&ended), ["permission denied"]);
    assert_eq!(read(&local.path().join("a.txt")), b"original");
    assert_eq!(tree(&server.at("")), Vec::<String>::new(), "no file, no temporary file");
    assert_eq!(server.writers(), 0);
}

#[test]
fn a_file_the_server_shows_at_another_size_than_was_sent_is_not_put_in_place_and_keeps_its_original() {
    let (server, local) = one_file();
    server.switch(|switches| switches.size_skew = 5);

    let ended = send(&mut Rig::new(), OpKind::Move, &server, local.path(), &["a.txt"]);

    assert_eq!(
        said(&ended),
        ["the file on the server is not as large as the file here"]
    );
    assert_eq!(read(&local.path().join("a.txt")), b"original");
    assert_eq!(tree(&server.at("")), Vec::<String>::new());
}

#[test]
fn a_file_that_is_not_what_the_server_names_after_the_rename_keeps_its_original() {
    let (server, local) = one_file();
    let target = server.at("a.txt");

    after_rename(&server, move || fs::write(&target, b"short").expect("rewritten"));

    let ended = send(&mut Rig::new(), OpKind::Move, &server, local.path(), &["a.txt"]);

    assert_eq!(
        said(&ended),
        ["Kept the original: the file on the server is not what was sent"]
    );
    assert_eq!(read(&local.path().join("a.txt")), b"original");
}

#[test]
fn a_copy_the_read_back_shows_changed_keeps_the_original() {
    let (server, local) = one_file();
    let mut request = upload(OpKind::Move, &server, "/", local.path(), &["a.txt"]);
    request.verify = true;
    server.switch(|switches| switches.corrupt_writes = true);

    let ended = Rig::new().run(request);

    assert_eq!(said(&ended), ["the copy does not match the original"]);
    assert_eq!(read(&local.path().join("a.txt")), b"original");
    assert_eq!(tree(&server.at("")), Vec::<String>::new());
}

#[test]
fn a_file_that_grows_while_it_is_sent_is_not_put_in_place_and_its_original_stays() {
    let (server, local) = one_file();
    let grown = local.path().join("a.txt");

    server.switch(|switches| {
        switches.at_first_write = Some(Arc::new(move || {
            fs::write(&grown, b"original, and then some").expect("grown");
        }));
    });

    let ended = send(&mut Rig::new(), OpKind::Move, &server, local.path(), &["a.txt"]);

    assert_eq!(said(&ended), ["the file got longer while it was copied"]);
    assert_eq!(read(&local.path().join("a.txt")), b"original, and then some");
    assert_eq!(tree(&server.at("")), Vec::<String>::new());
}

/// Rewrites the file `path` in the same size, a time later than it had.
fn rewrite_in_place(path: PathBuf) -> impl Fn() + Send + Sync + 'static {
    move || {
        fs::write(&path, b"ORIGINAL").expect("rewritten");
        set_times(&path, long_ago());
    }
}

#[test]
fn a_file_that_was_rewritten_after_it_was_read_keeps_its_original() {
    let (server, local) = one_file();

    after_rename(&server, rewrite_in_place(local.path().join("a.txt")));
    let ended = send(&mut Rig::new(), OpKind::Move, &server, local.path(), &["a.txt"]);

    assert_eq!(said(&ended), [KEPT]);
    assert_eq!(read(&local.path().join("a.txt")), b"ORIGINAL");
    assert_eq!(read(&server.at("a.txt")), b"original", "the copy is whole");
}

#[cfg(unix)]
#[test]
fn a_file_that_another_file_replaced_or_a_link_took_the_place_of_keeps_its_own_originals() {
    for (name, as_link) in [("replaced", false), ("linked", true)] {
        let (server, local) = one_file();
        let (path, other) = (local.path().join("a.txt"), local.path().join("other"));
        fs::write(&other, b"original").expect("other");
        let seen = fs::metadata(&path).expect("file").modified().expect("time");

        after_rename(&server, move || {
            fs::remove_file(&path).expect("removed");
            if as_link {
                std::os::unix::fs::symlink(&other, &path).expect("link");
            } else {
                fs::rename(&other, &path).expect("renamed");
                fs::File::options()
                    .write(true)
                    .open(&path)
                    .expect("open")
                    .set_modified(seen)
                    .expect("time");
            }
        });

        let ended = send(&mut Rig::new(), OpKind::Move, &server, local.path(), &["a.txt"]);

        assert_eq!(said(&ended), [KEPT], "{name}");
        assert_eq!(
            read(&local.path().join("a.txt")),
            b"original",
            "{name}: what is there is left alone"
        );
        assert_eq!(read(&server.at("a.txt")), b"original", "{name}");
    }
}

#[test]
fn a_move_leaves_no_temporary_file_on_either_side_whatever_happens_to_an_item() {
    let local = temp();
    put(local.path(), "ok.txt", b"ok");
    put(local.path(), "bad.txt", b"bad");
    let server = Fake::new();
    server.switch(|switches| switches.fail_writes_after = Some(0));

    let ended = send(
        &mut Rig::new(),
        OpKind::Move,
        &server,
        local.path(),
        &["ok.txt", "bad.txt"],
    );

    assert_eq!(ended.errors.len(), 2, "{:?}", said(&ended));
    assert_eq!(tree(local.path()), ["bad.txt", "ok.txt"]);
    assert!(has_no_partial_files(&server.at("")));
    assert_eq!(tree(&server.at("")), Vec::<String>::new());
}
