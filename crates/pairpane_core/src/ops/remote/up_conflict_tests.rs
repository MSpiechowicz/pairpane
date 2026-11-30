//! A name the server has already: the question it asks, how a replacement is made, and what a job never does (replace
//! what it wrote itself, write through a link, put a file over a folder or a folder over a file).

use std::fs;
use std::sync::Arc;

use pretty_assertions::assert_eq;

use crate::model::{Answer, OpKind, Outcome};

use super::super::testing::{Rig, long_ago, put, read, set_times, temp, tree};
use super::testing::{Fake, answered, both_have_a, said, send, upload};

#[test]
fn a_name_the_server_has_is_asked_about_without_a_compare_and_kept_on_skip() {
    let (server, local) = both_have_a();
    let request = upload(OpKind::Copy, &server, "/", local.path(), &["a.txt"]);

    let (question, ended) = answered(&mut Rig::new(), request, Answer::Skip);

    assert!(!question.comparable, "the server's file cannot be compared");
    assert_eq!((question.source.size, question.target.size), (3, 3));
    assert_eq!(question.suggested, "a (2).txt");
    assert_eq!((ended.skipped, ended.errors.len()), (1, 0));
    assert_eq!(read(&server.at("a.txt")), b"old");
    assert_eq!(tree(&server.at("")), ["a.txt"], "no temporary file is left");
}

#[test]
fn overwrite_replaces_by_moving_the_old_file_aside_and_rename_keeps_both() {
    let (server, local) = both_have_a();
    let mut rig = Rig::new();
    let request = upload(OpKind::Copy, &server, "/", local.path(), &["a.txt"]);

    answered(&mut rig, request.clone(), Answer::Rename);
    answered(&mut rig, request, Answer::Overwrite);

    assert_eq!(read(&server.at("a.txt")), b"new");
    assert_eq!(read(&server.at("a (2).txt")), b"new");
    assert_eq!(
        tree(&server.at("")),
        ["a (2).txt", "a.txt"],
        "the old file is gone with its temporary name"
    );
    assert_eq!(read(&local.path().join("a.txt")), b"new");
}

#[cfg(unix)]
#[test]
fn a_replaced_file_takes_the_mode_of_the_file_that_replaces_it() {
    use std::os::unix::fs::PermissionsExt;

    let (server, local) = both_have_a();
    fs::set_permissions(server.at("a.txt"), fs::Permissions::from_mode(0o600)).expect("mode");
    fs::set_permissions(local.path().join("a.txt"), fs::Permissions::from_mode(0o640)).expect("mode");
    let request = upload(OpKind::Copy, &server, "/", local.path(), &["a.txt"]);

    answered(&mut Rig::new(), request, Answer::Overwrite);

    assert_eq!(
        fs::metadata(server.at("a.txt")).expect("file").permissions().mode() & 0o777,
        0o640
    );
}

#[test]
fn an_answer_for_all_decides_every_later_conflict() {
    let server = Fake::new();
    let local = temp();
    for name in ["a", "b", "c"] {
        server.put(name, b"old");
        put(local.path(), name, b"new");
    }
    let mut rig = Rig::new();

    let job = rig.start(upload(OpKind::Copy, &server, "/", local.path(), &["a", "b", "c"]));
    rig.answer_next(job, Answer::Skip, true);
    let ended = rig.wait_ended(job);

    assert_eq!((ended.skipped, ended.errors.len()), (3, 0));
    assert_eq!(read(&server.at("c")), b"old");

    let job = rig.start(upload(OpKind::Copy, &server, "/", local.path(), &["a", "b", "c"]));
    rig.answer_next(job, Answer::Overwrite, true);

    assert_eq!(rig.wait_ended(job).outcome, Outcome::Done);
    assert_eq!(read(&server.at("c")), b"new");
    assert_eq!(tree(&server.at("")), ["a", "b", "c"]);
}

#[test]
fn overwrite_older_replaces_only_a_file_that_is_older() {
    let server = Fake::new();
    let local = temp();
    for name in ["stale", "fresh"] {
        server.put(name, b"old");
        put(local.path(), name, b"new");
    }
    set_times(&server.at("stale"), long_ago());
    set_times(&local.path().join("fresh"), long_ago());
    let mut rig = Rig::new();

    let job = rig.start(upload(OpKind::Copy, &server, "/", local.path(), &["stale", "fresh"]));
    rig.answer_next(job, Answer::OverwriteOlder, true);
    let ended = rig.wait_ended(job);

    assert_eq!(ended.skipped, 1);
    assert_eq!(read(&server.at("stale")), b"new");
    assert_eq!(read(&server.at("fresh")), b"old");
}

#[test]
fn a_folder_at_the_name_of_a_file_and_a_file_at_the_name_of_a_folder_are_refused_and_nothing_is_asked() {
    let server = Fake::new();
    server.put("x/inside", b"i");
    server.put("y", b"a file");
    let local = temp();
    put(local.path(), "x", b"a file here");
    put(local.path(), "y/f.txt", b"f");

    let ended = send(&mut Rig::new(), OpKind::Copy, &server, local.path(), &["x", "y"]);

    assert_eq!(
        said(&ended),
        [
            "a folder on the server has the name of this file",
            "a file or link on the server has the name of this folder"
        ]
    );
    assert_eq!(tree(&server.at("")), ["x/", "x/inside", "y"]);
    assert_eq!(read(&server.at("y")), b"a file");
}

#[cfg(unix)]
#[test]
fn nothing_is_written_through_a_link_of_the_server() {
    let server = Fake::new();
    server.put("elsewhere/target.txt", b"mine");
    std::os::unix::fs::symlink("elsewhere", server.at("dir")).expect("link");
    std::os::unix::fs::symlink("elsewhere/target.txt", server.at("file")).expect("link");
    std::os::unix::fs::symlink("elsewhere/nothing", server.at("dangling")).expect("link");
    let local = temp();
    put(local.path(), "dir/new.txt", b"x");
    put(local.path(), "file", b"over a link");
    put(local.path(), "dangling", b"over a dangling link");

    let mut rig = Rig::new();

    let ended = send(&mut rig, OpKind::Copy, &server, local.path(), &["dir"]);
    assert_eq!(
        said(&ended),
        ["a file or link on the server has the name of this folder"]
    );

    let job = rig.start(upload(OpKind::Copy, &server, "/", local.path(), &["file", "dangling"]));
    rig.answer_next(job, Answer::Overwrite, true);
    assert_eq!(rig.wait_ended(job).errors.len(), 0);

    assert_eq!(
        read(&server.at("elsewhere/target.txt")),
        b"mine",
        "what the link leads to stays"
    );
    assert_eq!(tree(&server.at("elsewhere")), ["target.txt"]);
    assert!(
        fs::symlink_metadata(server.at("file")).expect("item").is_file(),
        "the link itself was replaced"
    );
    assert_eq!(read(&server.at("file")), b"over a link");
    assert_eq!(read(&server.at("dangling")), b"over a dangling link");
}

#[test]
fn a_folder_that_is_on_the_server_already_is_merged_into_and_left_as_it_is() {
    let server = Fake::new();
    server.put("d/old.txt", b"old");
    set_times(&server.at("d"), long_ago());
    let local = temp();
    put(local.path(), "d/new.txt", b"new");

    let ended = send(&mut Rig::new(), OpKind::Copy, &server, local.path(), &["d"]);

    assert_eq!(ended.errors.len(), 0, "{:?}", said(&ended));
    assert_eq!(tree(&server.at("")), ["d/", "d/new.txt", "d/old.txt"]);
    assert_ne!(
        super::super::testing::modified(&server.at("d")),
        long_ago(),
        "its time is the server's own now"
    );
}

#[test]
fn a_name_that_is_taken_while_the_file_is_written_is_not_overwritten_but_asked_about_again() {
    let local = temp();
    put(local.path(), "a.txt", b"from here");
    let server = Fake::new();
    let target = server.at("a.txt");

    server.switch(|switches| {
        switches.at_first_write = Some(Arc::new(move || fs::write(&target, b"made meanwhile").expect("file")));
    });
    let request = upload(OpKind::Copy, &server, "/", local.path(), &["a.txt"]);

    let (question, ended) = answered(&mut Rig::new(), request, Answer::Skip);

    assert_eq!(question.target.size, 14);
    assert_eq!(ended.outcome, Outcome::Done);
    assert_eq!(read(&server.at("a.txt")), b"made meanwhile");
    assert_eq!(tree(&server.at("")), ["a.txt"], "the temporary file is gone");
}

#[test]
fn looking_for_a_free_name_stops_asking_the_server_after_it_failed_once() {
    let (server, local) = both_have_a();
    let request = upload(OpKind::Copy, &server, "/", local.path(), &["a.txt"]);

    // The look at the target is the first single look; the next, for the name to suggest, fails.
    server.switch(|switches| switches.fail_lstats_from = Some(2));
    let job_ended = Rig::new().run(request);

    assert_eq!(said(&job_ended), ["the server could not look at it"]);
    assert!(server.round_trips() < 50, "{} calls", server.round_trips());
    assert_eq!(read(&server.at("a.txt")), b"old");
}

/// Two names of this computer that a server that does not tell `A.txt` from `a.txt` gives one name (only Linux can hold both
/// here).
#[cfg(target_os = "linux")]
mod meeting {
    use super::{Answer, Arc, Fake, OpKind, Outcome, Rig, assert_eq, put, read, said, send, temp, tree, upload};

    fn server_and_files() -> (Arc<Fake>, tempfile::TempDir) {
        let server = Fake::new();
        server.switch(|switches| switches.case_insensitive = true);
        let local = temp();
        put(local.path(), "A.txt", b"first");
        put(local.path(), "a.txt", b"second");

        (server, local)
    }

    #[test]
    fn the_second_of_two_items_with_one_name_is_not_asked_about_and_never_replaces_the_first() {
        let (server, local) = server_and_files();

        let ended = send(
            &mut Rig::new(),
            OpKind::Move,
            &server,
            local.path(),
            &["A.txt", "a.txt"],
        );

        assert_eq!(ended.outcome, Outcome::Done);
        assert_eq!(said(&ended), ["two items here have the same name on the server"]);
        assert_eq!(read(&server.at("a.txt")), b"first");
        assert_eq!(tree(local.path()), ["a.txt"], "the original of the second stays");
        assert_eq!(read(&local.path().join("a.txt")), b"second");
    }

    #[test]
    fn an_answer_to_replace_all_that_was_given_before_does_not_replace_what_the_job_wrote() {
        let (server, local) = server_and_files();
        put(local.path(), "x.txt", b"mine");
        server.put("x.txt", b"theirs");
        let mut rig = Rig::new();

        let job = rig.start(upload(
            OpKind::Copy,
            &server,
            "/",
            local.path(),
            &["x.txt", "A.txt", "a.txt"],
        ));
        rig.answer_next(job, Answer::Overwrite, true);
        let ended = rig.wait_ended(job);

        assert_eq!(said(&ended), ["two items here have the same name on the server"]);
        assert_eq!(read(&server.at("x.txt")), b"mine");
        assert_eq!(read(&server.at("a.txt")), b"first");
    }

    /// Two names of this computer that a server folds to one (letters composed and decomposed; a name with and without a
    /// trailing dot or space), met by a move whose first question is answered with "replace all": the second item is not a
    /// name that the answer applies to, and the first is not lost.
    fn met_by_overwrite_all(first: &str, second: &str) {
        let server = Fake::new();
        server.switch(|switches| switches.case_insensitive = true);
        server.put("x.txt", b"theirs");
        let local = temp();
        put(local.path(), "x.txt", b"mine");
        put(local.path(), first, b"first");
        put(local.path(), second, b"second");
        let mut rig = Rig::new();

        let job = rig.start(upload(
            OpKind::Move,
            &server,
            "/",
            local.path(),
            &["x.txt", first, second],
        ));
        rig.answer_next(job, Answer::Overwrite, true);
        let ended = rig.wait_ended(job);

        let held: Vec<String> = tree(&server.at(""))
            .into_iter()
            .filter(|name| name != "x.txt")
            .collect();
        assert_eq!(
            said(&ended),
            ["two items here have the same name on the server"],
            "{first:?} {second:?}"
        );
        assert_eq!(read(&server.at("x.txt")), b"mine", "the answer was used");
        assert_eq!(held.len(), 1, "one file for the two items: {held:?}");
        assert_eq!(read(&server.at(&held[0])), b"first", "{held:?}");
        assert_eq!(tree(local.path()), [second], "the original of the second stays");
        assert_eq!(read(&local.path().join(second)), b"second");
    }

    #[test]
    fn names_that_differ_by_composition_or_a_trailing_dot_are_one_name_to_a_server_that_folds_them() {
        met_by_overwrite_all("caf\u{e9}.txt", "cafe\u{301}.txt");
        met_by_overwrite_all("a", "a.");
        met_by_overwrite_all("b", "b ");
    }

    #[test]
    fn two_folders_with_one_name_are_not_merged_and_the_second_stays_here() {
        let server = Fake::new();
        server.switch(|switches| switches.case_insensitive = true);
        let local = temp();
        put(local.path(), "Dir/x.txt", b"x");
        put(local.path(), "dir/y.txt", b"y");

        let ended = send(&mut Rig::new(), OpKind::Move, &server, local.path(), &["Dir", "dir"]);

        assert_eq!(said(&ended), ["two items here have the same name on the server"]);
        assert_eq!(tree(&server.at("")), ["dir/", "dir/x.txt"]);
        assert_eq!(tree(local.path()), ["dir/", "dir/y.txt"]);
    }
}
