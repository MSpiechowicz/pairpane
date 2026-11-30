//! An upload that goes wrong or is stopped: a write that fails, a connection that is lost, a cancel, a panic, a replacement that
//! cannot be finished. Whatever happens, no temporary file, no probe and no open handle is left, and no call that changes the
//! server is made twice.

use std::io::ErrorKind;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use pretty_assertions::assert_eq;

use crate::model::{Answer, ControlAction, JobId, OpKind, Outcome};

use super::super::testing::{Ended, Rig, pattern, put, read, temp, tree};
use super::replace::NEW_MAYBE;
use super::testing::{Fake, answered, both_have_a, failure, said, send, upload};

/// Items to upload: the files `a`, `b`, `c` and `d` of a folder of this computer.
fn four_files() -> tempfile::TempDir {
    let local = temp();
    for name in ["a", "b", "c", "d"] {
        put(local.path(), name, name.as_bytes());
    }

    local
}

#[test]
fn a_connection_lost_in_the_middle_of_a_file_fails_that_item_only() {
    let local = temp();
    put(local.path(), "big.bin", &pattern(2_500_000));
    put(local.path(), "small.txt", b"small");
    let server = Fake::new();
    server.switch(|switches| switches.fail_writes_after = Some(1_000_000));

    let ended = send(
        &mut Rig::new(),
        OpKind::Copy,
        &server,
        local.path(),
        &["big.bin", "small.txt"],
    );

    assert_eq!(ended.outcome, Outcome::Done);
    assert_eq!(ended.errors.len(), 1);
    assert_eq!(ended.errors[0].path, "big.bin");
    assert_eq!(
        tree(&server.at("")),
        ["small.txt"],
        "no half file, no temporary file, no probe"
    );
    assert_eq!(server.writers(), 0);
}

#[test]
fn a_server_that_is_gone_fails_the_job_and_the_next_item_is_not_tried() {
    let local = four_files();
    let server = Fake::new();
    // The probe is the first file made; the first item's temporary file is the second.
    server.switch(|switches| switches.create_errors = [None, Some(ErrorKind::NotConnected)].into());

    let ended = send(&mut Rig::new(), OpKind::Move, &server, local.path(), &["a", "b"]);

    assert!(matches!(ended.outcome, Outcome::Failed { .. }), "{:?}", ended.outcome);
    assert_eq!(tree(&server.at("")), Vec::<String>::new());
    assert_eq!(tree(local.path()), ["a", "b", "c", "d"]);
}

#[test]
fn three_items_in_a_row_that_time_out_or_are_refused_a_connection_fail_the_job() {
    for kind in [
        ErrorKind::TimedOut,
        ErrorKind::ConnectionRefused,
        ErrorKind::ConnectionAborted,
    ] {
        let local = four_files();
        let server = Fake::new();
        server.switch(|switches| switches.create_errors = [None, Some(kind), Some(kind), Some(kind)].into());

        let ended = send(
            &mut Rig::new(),
            OpKind::Copy,
            &server,
            local.path(),
            &["a", "b", "c", "d"],
        );

        assert_eq!(failure(&ended), "the server stopped answering", "{kind:?}");
        assert_eq!(ended.errors.len(), 3, "{kind:?}");
        assert_eq!(
            tree(&server.at("")),
            Vec::<String>::new(),
            "{kind:?}: the fourth is not tried"
        );
    }
}

#[test]
fn an_answer_between_the_failures_starts_the_count_again() {
    let local = four_files();
    let server = Fake::new();
    let lost = Some(ErrorKind::ConnectionAborted);
    server.switch(|switches| switches.create_errors = [None, lost, lost, None, lost].into());

    let ended = send(
        &mut Rig::new(),
        OpKind::Copy,
        &server,
        local.path(),
        &["a", "b", "c", "d"],
    );

    assert_eq!(ended.outcome, Outcome::Done);
    assert_eq!(ended.errors.len(), 3);
    assert_eq!(
        tree(&server.at("")),
        ["c"],
        "the fourth fails alone: the count began again at the third"
    );
}

#[test]
fn a_file_made_while_the_connection_was_lost_is_not_left_behind() {
    let local = temp();
    put(local.path(), "a.txt", b"a");
    let server = Fake::new();
    // The server made the temporary file, and the answer never came: there is no writer to remove it.
    server.switch(|switches| switches.lose_creation = Some((".part", ErrorKind::ConnectionAborted)));

    let ended = send(&mut Rig::new(), OpKind::Move, &server, local.path(), &["a.txt"]);

    assert_eq!(ended.errors.len(), 1);
    assert_eq!(tree(&server.at("")), Vec::<String>::new(), "no temporary file");
    assert_eq!(read(&local.path().join("a.txt")), b"a");
}

#[test]
fn a_probe_made_while_the_connection_was_lost_is_not_left_behind() {
    let local = temp();
    put(local.path(), "a.txt", b"a");
    let server = Fake::new();
    server.switch(|switches| switches.lose_creation = Some(("-probe", ErrorKind::ConnectionAborted)));

    let ended = send(&mut Rig::new(), OpKind::Move, &server, local.path(), &["a.txt"]);

    assert!(failure(&ended).starts_with("Nothing was copied"), "{ended:?}");
    assert_eq!(tree(&server.at("")), Vec::<String>::new(), "no probe, and nothing else");
    assert_eq!(read(&local.path().join("a.txt")), b"a");
}

#[test]
fn a_call_that_changes_the_server_and_fails_is_not_made_again() {
    let (server, local) = (Fake::new(), temp());
    put(local.path(), "a.txt", b"a");
    server.switch(|switches| switches.rename_errors = [Some(ErrorKind::ConnectionAborted)].into());

    let ended = send(&mut Rig::new(), OpKind::Move, &server, local.path(), &["a.txt"]);

    assert_eq!(ended.errors.len(), 1);
    assert_eq!(server.renames(), 1, "the rename was asked once");
    assert_eq!(tree(&server.at("")), Vec::<String>::new(), "no temporary file");
    assert_eq!(read(&local.path().join("a.txt")), b"a");
}

/// Makes every write of the server wait for a cancel; the receiver hears when the first one starts.
fn hang_writes(server: &Fake) -> mpsc::Receiver<()> {
    let (sender, started) = mpsc::channel();

    server.switch(|switches| {
        switches.hang_writes = true;
        switches.at_first_write = Some(Arc::new(move || sender.send(()).expect("listening")));
    });

    started
}

/// Cancels `job` once its first write has started, and waits for its end: how it ended, and how long that took.
fn cancel_once_started(rig: &mut Rig, job: JobId, started: &mpsc::Receiver<()>) -> (Ended, Duration) {
    started
        .recv_timeout(Duration::from_secs(10))
        .expect("the write started");
    let cancelled_at = Instant::now();

    rig.engine.control(job, ControlAction::Cancel).expect("known job");
    let ended = rig.wait_ended(job);

    (ended, cancelled_at.elapsed())
}

#[test]
fn a_cancel_stops_a_write_that_never_answers_and_leaves_nothing() {
    let local = temp();
    put(local.path(), "d/big.bin", &pattern(1_000_000));
    let server = Fake::new();
    let started = hang_writes(&server);
    let mut rig = Rig::new();

    let job = rig.start(upload(OpKind::Move, &server, "/", local.path(), &["d"]));
    let (ended, took) = cancel_once_started(&mut rig, job, &started);

    assert_eq!(ended.outcome, Outcome::Cancelled);
    assert!(took < Duration::from_secs(2), "the write was interrupted");
    assert_eq!(
        tree(&server.at("")),
        ["d/"],
        "no temporary file, no probe: the folder that was made stays"
    );
    assert_eq!(server.writers(), 0);
    assert_eq!(tree(local.path()), ["d/", "d/big.bin"], "nothing was removed");
}

#[test]
fn a_cancelled_job_before_it_starts_leaves_no_trace() {
    let (server, local) = (Fake::new(), four_files());
    let mut rig = Rig::paused_at_start();

    let job = rig.start(upload(OpKind::Copy, &server, "/", local.path(), &["a"]));
    let ended = rig.cancel_when_paused(job);

    assert_eq!(ended.outcome, Outcome::Cancelled);
    assert_eq!(tree(&server.at("")), Vec::<String>::new());
}

#[test]
fn a_panic_in_the_middle_of_a_file_leaves_nothing() {
    let local = temp();
    put(local.path(), "d/a.bin", &pattern(1_000));
    let server = Fake::new();
    server.switch(|switches| switches.panic_writes = true);

    let ended = send(&mut Rig::new(), OpKind::Move, &server, local.path(), &["d"]);

    assert!(matches!(ended.outcome, Outcome::Failed { .. }), "{:?}", ended.outcome);
    assert_eq!(tree(&server.at("")), ["d/"], "no temporary file, no probe");
    assert_eq!(server.writers(), 0);
    assert_eq!(read(&local.path().join("d/a.bin")), pattern(1_000));
}

/// What a move of the local `a.txt` over the server's, answered with an overwrite, says of its item.
fn replace_with(server: &Arc<Fake>, local: &tempfile::TempDir) -> Vec<String> {
    let request = upload(OpKind::Move, server, "/", local.path(), &["a.txt"]);
    let (_, ended) = answered(&mut Rig::new(), request, Answer::Overwrite);

    said(&ended)
}

/// The original of the move is where it was: the new file was not put in place.
fn original_is_kept(local: &tempfile::TempDir) {
    assert_eq!(read(&local.path().join("a.txt")), b"new");
}

#[test]
fn an_old_file_that_cannot_be_moved_aside_stays_and_nothing_is_put_in_place() {
    let (server, local) = both_have_a();
    server.switch(|switches| switches.rename_errors = [Some(ErrorKind::PermissionDenied)].into());

    let said = replace_with(&server, &local);

    original_is_kept(&local);
    assert_eq!(
        said,
        ["Kept the old file: it could not be moved aside: permission denied"]
    );
    assert_eq!(tree(&server.at("")), ["a.txt"]);
    assert_eq!(read(&server.at("a.txt")), b"old");
}

#[test]
fn an_old_file_whose_set_aside_got_no_answer_is_said_to_be_perhaps_under_a_temporary_name() {
    for kind in [ErrorKind::TimedOut, ErrorKind::ConnectionAborted, ErrorKind::Other] {
        let (server, local) = both_have_a();
        server.switch(|switches| switches.rename_errors = [Some(kind)].into());

        let said = replace_with(&server, &local);

        original_is_kept(&local);
        assert_eq!(said.len(), 1, "{kind:?}: {said:?}");
        assert!(
            said[0].starts_with("The old file may stay on the server under a name that starts with .pairpane-"),
            "{kind:?}: {said:?}"
        );
        assert!(!said[0].contains("Kept the old file"), "{said:?}");
        assert_eq!(server.renames(), 1, "{kind:?}: asked once");
    }
}

#[test]
fn a_new_file_that_cannot_be_put_in_place_has_the_old_one_back() {
    let (server, local) = both_have_a();
    server.switch(|switches| switches.rename_errors = [None, Some(ErrorKind::PermissionDenied)].into());

    let said = replace_with(&server, &local);

    original_is_kept(&local);
    assert_eq!(
        said,
        ["Kept the old file: the new one could not be put in place: permission denied"]
    );
    assert_eq!(
        tree(&server.at("")),
        ["a.txt"],
        "the temporary file and the old name are gone"
    );
    assert_eq!(read(&server.at("a.txt")), b"old");
}

#[test]
fn an_old_file_that_cannot_be_put_back_is_said_to_be_where_it_is() {
    let (server, local) = both_have_a();
    let failing = Some(ErrorKind::PermissionDenied);
    server.switch(|switches| switches.rename_errors = [None, failing, failing].into());

    let said = replace_with(&server, &local);
    let names = tree(&server.at(""));

    original_is_kept(&local);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0].starts_with("The old file stays on the server under a name that starts with .pairpane-"),
        "{said:?}"
    );
    assert_eq!(names.len(), 1, "only the old file, under a temporary name: {names:?}");
    assert!(
        names[0].starts_with(".pairpane-") && names[0].ends_with(".old"),
        "{names:?}"
    );
    assert_eq!(read(&server.at(&names[0])), b"old");
}

#[test]
fn a_rename_into_place_that_got_no_answer_but_was_made_says_the_new_file_may_be_in_place() {
    for kind in [ErrorKind::TimedOut, ErrorKind::ConnectionAborted] {
        let (server, local) = both_have_a();
        server.switch(|switches| switches.lose_rename = Some((2, kind)));

        let said = replace_with(&server, &local);

        original_is_kept(&local);
        assert_eq!(said, [NEW_MAYBE], "{kind:?}");
        assert_eq!(read(&server.at("a.txt")), b"new", "{kind:?}");
    }
}

#[test]
fn an_old_file_that_cannot_be_removed_after_the_replacement_is_reported_and_the_new_file_stands() {
    let (server, local) = both_have_a();
    server.switch(|switches| switches.fail_remove = true);

    let said = replace_with(&server, &local);
    let names = tree(&server.at(""));

    assert_eq!(read(&server.at("a.txt")), b"new");
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0].starts_with("The file was replaced, but the old one stays on the server"),
        "{said:?}"
    );
    assert_eq!(names.len(), 2, "{names:?}");
    assert_eq!(
        tree(local.path()),
        Vec::<String>::new(),
        "a move still removes the original"
    );
}

#[test]
fn a_server_that_replaces_on_a_plain_rename_still_gets_a_replacement_through_the_old_file_being_moved_aside() {
    let (server, local) = both_have_a();
    server.switch(|switches| switches.replacing_rename = true);

    let said = replace_with(&server, &local);

    assert_eq!(said, Vec::<String>::new());
    assert_eq!(read(&server.at("a.txt")), b"new");
    assert_eq!(tree(&server.at("")), ["a.txt"]);
    assert_eq!(tree(local.path()), Vec::<String>::new());
}

#[test]
fn a_server_that_replaces_on_a_plain_rename_overwrites_a_file_that_appeared_meanwhile() {
    // The residual of the contract (see `RemoteFs`): where a rename replaces, the lookup before it is all there is.
    let (server, local) = (Fake::new(), temp());
    put(local.path(), "a.txt", b"mine");
    let target = server.at("a.txt");
    server.switch(|switches| {
        switches.replacing_rename = true;
        switches.at_first_write = Some(Arc::new(move || std::fs::write(&target, b"theirs").expect("file")));
    });

    let ended = send(&mut Rig::new(), OpKind::Copy, &server, local.path(), &["a.txt"]);

    assert_eq!(ended.outcome, Outcome::Done);
    assert_eq!(read(&server.at("a.txt")), b"mine");
}
