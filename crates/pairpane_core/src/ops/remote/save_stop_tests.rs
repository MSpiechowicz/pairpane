//! Saving a file of a server when something goes wrong: a failure of the server, of the connection or of the copy leaves
//! the old file under its name and nothing else, a refused or lost rename says where the old file is, and nothing that
//! changes the server is asked twice.

use std::fs;
use std::io::ErrorKind;
use std::sync::Arc;

use pretty_assertions::assert_eq;

use super::super::testing::{read, tree};
use super::replace::{NEW_MAYBE, OLD_KEPT, OLD_LEFT, OLD_MAYBE};
use super::save::{MODE_NOT_TAKEN, NOT_ANSWERED_AFTER, NOT_ANSWERED_BEFORE, NOT_THE_TEXT, NOT_WHOLE};
use super::save_tests::{assert_untouched, forbid_creating, save, save_now, saved, temporary, told, with_old};
use super::testing::{Fake, Switches};

#[test]
fn a_failure_before_the_file_is_put_in_place_leaves_the_old_file_and_nothing_else() {
    type Switch = Box<dyn Fn(&mut Switches)>;
    let cases: Vec<(&str, Switch, ErrorKind, Option<&str>)> = vec![
        (
            "create refused",
            Box::new(|switches| switches.create_errors.push_back(Some(ErrorKind::PermissionDenied))),
            ErrorKind::PermissionDenied,
            None,
        ),
        (
            "create lost",
            Box::new(|switches| switches.lose_creation = Some((".part", ErrorKind::TimedOut))),
            ErrorKind::TimedOut,
            Some(NOT_ANSWERED_BEFORE),
        ),
        (
            "write failed",
            Box::new(|switches| switches.fail_writes_after = Some(0)),
            ErrorKind::ConnectionAborted,
            None,
        ),
        (
            "finish failed",
            Box::new(|switches| switches.fail_finish = Some(ErrorKind::TimedOut)),
            ErrorKind::TimedOut,
            None,
        ),
        (
            "copy differs",
            Box::new(|switches| switches.corrupt_writes = true),
            ErrorKind::InvalidData,
            Some(NOT_THE_TEXT),
        ),
        (
            "not whole",
            Box::new(|switches| switches.size_skew = 1),
            ErrorKind::InvalidData,
            Some(NOT_WHOLE),
        ),
        (
            "mode not taken",
            Box::new(|switches| switches.refuse_setstat = true),
            ErrorKind::Unsupported,
            Some(MODE_NOT_TAKEN),
        ),
    ];

    for (what, set, kind, said) in cases {
        let server = with_old();
        server.switch(|switches| set(switches));

        let error = save_now(&server, "a.txt", b"new text").expect_err(what);

        assert_eq!(error.kind(), kind, "{what}: {error}");
        if let Some(said) = said {
            assert_eq!(error.to_string(), said, "{what}");
        }
        assert_eq!(server.renames(), 0, "{what}: nothing was moved");
        assert_untouched(&server, what);
    }
}

#[cfg(unix)]
#[test]
fn a_private_file_is_not_written_where_the_server_makes_files_open_and_takes_no_mode() {
    use std::os::unix::fs::PermissionsExt;

    let server = with_old();
    fs::set_permissions(server.at("a.txt"), fs::Permissions::from_mode(0o600)).expect("mode");
    server.switch(|switches| {
        switches.open_files = true;
        switches.mode_known_unsettable = true;
    });
    // A file made at all would fail with another error than the refusal.
    forbid_creating(&server);

    let error = save_now(&server, "a.txt", b"new text").expect_err("refused");

    assert_eq!(told(&error), (ErrorKind::Unsupported, MODE_NOT_TAKEN.to_owned()));
    assert_eq!(server.renames(), 0);
    assert_untouched(&server, "private, refused early");

    // A file that is not private has nothing to keep: it is saved.
    fs::set_permissions(server.at("a.txt"), fs::Permissions::from_mode(0o644)).expect("mode");
    server.switch(|switches| switches.create_errors.clear());

    saved(save_now(&server, "a.txt", b"new text"));
    assert_eq!(read(&server.at("a.txt")), b"new text");
}

#[test]
fn a_set_aside_that_is_refused_keeps_the_old_file_and_one_that_gets_no_answer_says_where_it_may_be() {
    let refused = with_old();
    refused.switch(|switches| switches.rename_errors.push_back(Some(ErrorKind::PermissionDenied)));
    let lost = with_old();
    lost.switch(|switches| switches.rename_errors.push_back(Some(ErrorKind::TimedOut)));

    let kept = save_now(&refused, "a.txt", b"new").expect_err("refused");
    let unknown = save_now(&lost, "a.txt", b"new").expect_err("no answer");

    assert_eq!(kept.kind(), ErrorKind::PermissionDenied);
    assert!(
        kept.to_string()
            .starts_with("Kept the old file: it could not be moved aside"),
        "{kept}"
    );
    assert_untouched(&refused, "refused");
    assert_eq!(told(&unknown), (ErrorKind::TimedOut, OLD_MAYBE.to_owned()));
    assert_untouched(&lost, "lost");
    assert_eq!(lost.renames(), 1, "the set-aside is not asked again");
}

#[test]
fn a_rename_into_place_that_fails_puts_the_old_file_back_or_says_where_it_stays() {
    // Refused once: the old file is put back.
    let put_back = with_old();
    put_back.switch(|switches| switches.rename_errors.extend([None, Some(ErrorKind::PermissionDenied)]));
    // Refused, and the put-back refused too.
    let stays = with_old();
    stays.switch(|switches| {
        switches.rename_errors.extend([
            None,
            Some(ErrorKind::PermissionDenied),
            Some(ErrorKind::PermissionDenied),
        ]);
    });
    // No answer: asked once, and the old file is put back.
    let lost = with_old();
    lost.switch(|switches| switches.rename_errors.extend([None, Some(ErrorKind::TimedOut)]));

    let kept = save_now(&put_back, "a.txt", b"new").expect_err("refused");
    let aside = save_now(&stays, "a.txt", b"new").expect_err("refused twice");
    let unknown = save_now(&lost, "a.txt", b"new").expect_err("no answer");

    assert!(
        kept.to_string()
            .starts_with("Kept the old file: the new one could not be put in place"),
        "{kept}"
    );
    assert_untouched(&put_back, "put back");
    assert_eq!(put_back.renames(), 3);
    assert_eq!(told(&aside), (ErrorKind::PermissionDenied, OLD_KEPT.to_owned()));
    let old = temporary(&stays);
    assert_eq!(old.len(), 1, "{old:?}");
    assert!(old[0].ends_with(".old"));
    assert_eq!(
        read(&stays.at(&old[0])),
        b"old",
        "the old file stays under its temporary name"
    );
    assert_eq!(tree(&stays.at("")), old, "and the new one is not left");
    assert!(unknown.to_string().starts_with("Kept the old file"), "{unknown}");
    assert_untouched(&lost, "lost");
    assert_eq!(lost.renames(), 3, "the rename into place is not asked again");
}

#[test]
fn a_read_back_that_is_shorter_than_the_text_is_told_in_the_words_of_a_save() {
    let server = with_old();
    let root = server.at("");
    // The first read of the temporary file finds it cut short.
    server.switch(|switches| {
        switches.at_first_read = Some(Arc::new(move || {
            for entry in fs::read_dir(&root).expect("folder").flatten() {
                if entry.file_name().to_string_lossy().ends_with(".part") {
                    fs::write(entry.path(), b"cut").expect("cut");
                }
            }
        }));
    });

    let error = save_now(&server, "a.txt", b"the whole text").expect_err("not whole");

    assert_eq!(told(&error), (ErrorKind::InvalidData, NOT_WHOLE.to_owned()));
    assert_untouched(&server, "not whole");
}

#[test]
fn a_rename_into_place_that_got_no_answer_but_was_made_says_the_new_file_may_be_in_place() {
    for kind in [ErrorKind::TimedOut, ErrorKind::ConnectionAborted] {
        let server = with_old();
        // The third call, the rename into place, is made and not answered: the name is taken by the new file, so the old one
        // cannot be put back.
        server.switch(|switches| switches.lose_rename = Some((2, kind)));

        let error = save_now(&server, "a.txt", b"new").expect_err("no answer");

        assert_eq!(told(&error), (kind, NEW_MAYBE.to_owned()), "{kind:?}");
        assert_eq!(read(&server.at("a.txt")), b"new", "{kind:?}");
        let old = temporary(&server);
        assert_eq!(old.len(), 1, "{kind:?}: {old:?}");
        assert_eq!(read(&server.at(&old[0])), b"old", "{kind:?}");
        assert_eq!(
            server.renames(),
            3,
            "{kind:?}: the rename into place is not asked again"
        );
    }
}

#[test]
fn a_file_that_cannot_be_made_again_with_no_answer_says_it_may_or_may_not_be_there() {
    let server = Fake::new();
    server.switch(|switches| switches.rename_errors.push_back(Some(ErrorKind::TimedOut)));

    let error = save(&server, "a.txt", b"mine", "server-0-0", true).expect_err("no answer");

    assert_eq!(told(&error), (ErrorKind::TimedOut, NOT_ANSWERED_AFTER.to_owned()));
    assert_eq!(server.renames(), 1);
}

#[test]
fn a_creation_that_gets_no_answer_is_not_asked_again() {
    let server = with_old();
    server.switch(|switches| {
        switches
            .create_errors
            .extend([Some(ErrorKind::TimedOut), Some(ErrorKind::TimedOut)])
    });

    let error = save_now(&server, "a.txt", b"new").expect_err("no answer");

    assert_eq!(told(&error), (ErrorKind::TimedOut, NOT_ANSWERED_BEFORE.to_owned()));
    assert_eq!(server.switch_len(|switches| switches.create_errors.len()), 1);
    assert_untouched(&server, "no answer");
}

#[test]
fn an_old_file_that_cannot_be_removed_is_a_save_with_a_note() {
    let server = with_old();
    server.switch(|switches| switches.remove_errors.push_back(Some(ErrorKind::PermissionDenied)));

    let (_, _, note) = saved(save_now(&server, "a.txt", b"new"));

    assert_eq!(note.as_deref(), Some(OLD_LEFT));
    assert_eq!(read(&server.at("a.txt")), b"new");
    let old = temporary(&server);
    assert_eq!(old.len(), 1, "{old:?}");
    assert_eq!(read(&server.at(&old[0])), b"old");
}
