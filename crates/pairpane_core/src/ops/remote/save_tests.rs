//! Saving a file of a server: what is written and where, what a file that changed or went is answered, and that no failure
//! of the server, the connection or the copy leaves anything but the old file under its name.

use std::fs;
use std::io::{self, ErrorKind};
use std::sync::Arc;

use pretty_assertions::assert_eq;

use crate::model::EditSaved;
use crate::vfs::{RemoteFs, RemotePath};

use super::super::testing::{long_ago, modified, pattern, read, set_times, tree};
use super::fetch_tests::meta_of;
use super::save::{MODE_KEPT, OTHER_FOLDER};
use super::testing::Fake;
use super::{Expected, save_on_server, server_revision};

pub(super) const GONE: &str = "This file or its folder no longer exists on the server.";

/// Saves `bytes` as `name` of the folder `dir` of the server, which the file was opened from as `folder` says.
pub(super) fn save_in(
    server: &dyn RemoteFs,
    (dir, folder): (&str, &str),
    name: &str,
    bytes: &[u8],
    (revision, force): (&str, bool),
) -> io::Result<EditSaved> {
    let folder = RemotePath::new(folder).expect("path");
    let expected = Expected {
        revision,
        folder: &folder,
        force,
    };

    save_on_server(server, &RemotePath::new(dir).expect("path"), name, bytes, &expected)
}

/// [`save_in`] for the root folder.
pub(super) fn save(server: &Fake, name: &str, bytes: &[u8], revision: &str, force: bool) -> io::Result<EditSaved> {
    save_in(server, ("/", "/"), name, bytes, (revision, force))
}

/// What a look at `name` of the root says it is now: the revision a save at that time would be given.
pub(super) fn revision_of(server: &Fake, name: &str) -> String {
    server_revision(&meta_of(server, name))
}

/// [`save`] over the file as it is now, not forced.
pub(super) fn save_now(server: &Fake, name: &str, bytes: &[u8]) -> io::Result<EditSaved> {
    save(server, name, bytes, &revision_of(server, name), false)
}

/// The size, revision and note of a save that was done.
pub(super) fn saved(result: io::Result<EditSaved>) -> (u64, String, Option<String>) {
    match result.expect("saved") {
        EditSaved::Saved { size, revision, note } => (size, revision, note),
        other => panic!("not saved: {other:?}"),
    }
}

pub(super) fn told(error: &io::Error) -> (ErrorKind, String) {
    (error.kind(), error.to_string())
}

/// Makes the next file the server is asked to make fail, so that a save that makes one at all is told.
pub(super) fn forbid_creating(server: &Fake) {
    server.switch(|switches| switches.create_errors.push_back(Some(ErrorKind::PermissionDenied)));
}

/// A server with the file `a.txt` of "old" in it.
pub(super) fn with_old() -> Arc<Fake> {
    let server = Fake::new();
    server.put("a.txt", b"old");
    set_times(&server.at("a.txt"), long_ago());

    server
}

/// The names in the root folder of the server that start with `.pairpane-`, sorted.
pub(super) fn temporary(server: &Fake) -> Vec<String> {
    tree(&server.at(""))
        .into_iter()
        .filter(|name| name.starts_with(".pairpane-"))
        .collect()
}

/// The permission bits of the file `name` of the root folder of the server.
#[cfg(unix)]
fn mode_of(server: &Fake, name: &str) -> u32 {
    use std::os::unix::fs::PermissionsExt;

    fs::metadata(server.at(name)).expect("meta").permissions().mode() & 0o777
}

/// Asserts that the server holds the old `a.txt` and nothing else.
pub(super) fn assert_untouched(server: &Fake, what: &str) {
    assert_eq!(read(&server.at("a.txt")), b"old", "{what}");
    assert_eq!(tree(&server.at("")), ["a.txt"], "{what}");
}

#[test]
fn the_text_replaces_the_file_in_place_with_its_mode_and_the_time_of_now_and_leaves_nothing_else() {
    let server = with_old();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        fs::set_permissions(server.at("a.txt"), fs::Permissions::from_mode(0o640)).expect("mode");
    }

    let (size, revision, note) = saved(save_now(&server, "a.txt", b"new text"));

    assert_eq!((size, note), (8, None));
    assert_eq!(read(&server.at("a.txt")), b"new text");
    assert_eq!(
        tree(&server.at("")),
        ["a.txt"],
        "no temporary file and no old file stays"
    );
    assert_eq!(
        revision,
        revision_of(&server, "a.txt"),
        "the next save asks no question"
    );
    assert!(modified(&server.at("a.txt")) > long_ago() + std::time::Duration::from_secs(86_400 * 365));
    assert_eq!((server.renames(), server.removes(), server.syncs()), (2, 1, 1));
    #[cfg(unix)]
    assert_eq!(mode_of(&server, "a.txt"), 0o640);

    let again = saved(save(&server, "a.txt", b"second", &revision, false));
    assert_eq!(again.0, 6);
    assert_eq!(read(&server.at("a.txt")), b"second");
}

#[test]
fn a_text_of_many_chunks_and_an_empty_text_are_saved_exactly() {
    let server = with_old();
    let big = pattern(600 * 1024 + 17);

    saved(save_now(&server, "a.txt", &big));
    assert_eq!(read(&server.at("a.txt")), big);

    let (size, _, _) = saved(save_now(&server, "a.txt", b""));
    assert_eq!(size, 0);
    assert_eq!(read(&server.at("a.txt")), b"");
    assert_eq!(tree(&server.at("")), ["a.txt"]);
}

#[cfg(unix)]
#[test]
fn a_file_its_owner_cannot_read_is_saved_readable_to_its_owner_and_that_is_told() {
    use std::os::unix::fs::PermissionsExt;

    let server = with_old();
    fs::set_permissions(server.at("a.txt"), fs::Permissions::from_mode(0o200)).expect("mode");

    let (_, _, note) = saved(save_now(&server, "a.txt", b"new"));

    assert_eq!(note.as_deref(), Some(MODE_KEPT));
    assert_eq!(mode_of(&server, "a.txt"), 0o600);
    assert_eq!(fs::read(server.at("a.txt")).expect("readable"), b"new");
}

#[cfg(unix)]
#[test]
fn a_file_whose_mode_the_server_does_not_say_is_replaced_private_and_not_open_to_others() {
    use std::os::unix::fs::PermissionsExt;

    let server = with_old();
    fs::set_permissions(server.at("a.txt"), fs::Permissions::from_mode(0o664)).expect("mode");
    let seen = revision_of(&server, "a.txt");
    server.switch(|switches| switches.no_mode = true);

    let (_, _, note) = saved(save(&server, "a.txt", b"new", &seen, false));

    assert_eq!(note, None);
    assert_eq!(read(&server.at("a.txt")), b"new");
    assert_eq!(mode_of(&server, "a.txt"), 0o600);
}

#[test]
fn a_file_that_changed_since_it_was_read_is_answered_and_nothing_is_made_unless_the_save_forces() {
    let server = with_old();
    let seen = revision_of(&server, "a.txt");
    server.put("a.txt", b"somebody else's text");
    forbid_creating(&server);

    let answered = save(&server, "a.txt", b"mine", &seen, false).expect("answered");

    assert_eq!(answered, EditSaved::Changed { gone: false });
    assert_eq!(read(&server.at("a.txt")), b"somebody else's text");
    assert_eq!((server.renames(), server.removes()), (0, 0));
    assert_eq!(tree(&server.at("")), ["a.txt"]);

    server.switch(|switches| switches.create_errors.clear());
    saved(save(&server, "a.txt", b"mine", &seen, true));
    assert_eq!(read(&server.at("a.txt")), b"mine");
    assert_eq!(tree(&server.at("")), ["a.txt"]);
}

#[test]
fn a_file_rewritten_to_the_same_size_at_another_time_is_a_change() {
    let server = with_old();
    let seen = revision_of(&server, "a.txt");
    server.put("a.txt", b"xyz");
    set_times(&server.at("a.txt"), long_ago() + std::time::Duration::from_secs(5));

    let answered = save(&server, "a.txt", b"mine", &seen, false).expect("answered");

    assert_eq!(answered, EditSaved::Changed { gone: false });
}

#[test]
fn a_file_that_is_gone_is_answered_and_made_again_only_when_the_save_forces() {
    let server = with_old();
    let seen = revision_of(&server, "a.txt");
    fs::remove_file(server.at("a.txt")).expect("removed");
    forbid_creating(&server);

    let answered = save(&server, "a.txt", b"mine", &seen, false).expect("answered");

    assert_eq!(answered, EditSaved::Changed { gone: true });
    assert_eq!(tree(&server.at("")), Vec::<String>::new());

    server.switch(|switches| switches.create_errors.clear());
    let (size, revision, note) = saved(save(&server, "a.txt", b"mine", &seen, true));

    assert_eq!((size, note), (4, None));
    assert_eq!(read(&server.at("a.txt")), b"mine");
    assert_eq!(tree(&server.at("")), ["a.txt"]);
    assert_eq!(revision, revision_of(&server, "a.txt"));
    assert_eq!(server.renames(), 1, "made with one rename that refuses to replace");
    #[cfg(unix)]
    assert_eq!(mode_of(&server, "a.txt"), 0o644);
}

#[test]
fn a_file_made_by_someone_else_while_this_one_is_made_again_is_not_overwritten() {
    let server = Fake::new();
    let target = server.at("a.txt");
    server.switch(|switches| {
        switches.at_first_write = Some(Arc::new(move || fs::write(&target, b"theirs").expect("made")));
    });

    let answered = save(&server, "a.txt", b"mine", "server-3-1", true).expect("answered");

    assert_eq!(answered, EditSaved::Changed { gone: false });
    assert_eq!(tree(&server.at("")), ["a.txt"], "the temporary file is removed");
    assert_eq!(read(&server.at("a.txt")), b"theirs");
}

#[test]
fn a_file_that_changed_or_went_while_the_text_was_written_is_not_replaced() {
    for (what, force) in [("changed", false), ("went", false), ("went", true)] {
        let server = with_old();
        let seen = revision_of(&server, "a.txt");
        let target = server.at("a.txt");
        let meddle: Arc<dyn Fn() + Send + Sync> = if what == "changed" {
            Arc::new(move || fs::write(&target, b"somebody else's text").expect("changed"))
        } else {
            Arc::new(move || fs::remove_file(&target).expect("removed"))
        };
        server.switch(|switches| switches.at_first_write = Some(meddle));

        let answered = save(&server, "a.txt", b"mine", &seen, force);

        if force {
            // The save was meant to overwrite, and the file is made again.
            saved(answered);
            assert_eq!(read(&server.at("a.txt")), b"mine", "{what}");
        } else {
            assert_eq!(
                answered.expect("answered"),
                EditSaved::Changed { gone: what == "went" },
                "{what}"
            );
            assert_eq!(server.renames(), 0, "{what}: nothing was moved aside");
        }
        assert!(temporary(&server).is_empty(), "{what}: {:?}", tree(&server.at("")));
    }
}

#[test]
fn a_folder_that_is_gone_or_that_the_server_cannot_place_is_refused_before_anything_is_made() {
    let server = with_old();
    forbid_creating(&server);

    let gone = save_in(&*server, ("/nothing", "/nothing"), "a.txt", b"new", ("x", true)).expect_err("gone");
    server.switch(|switches| switches.no_realpath = true);
    let blind = save_now(&server, "a.txt", b"new").expect_err("no realpath");

    assert_eq!(told(&gone), (ErrorKind::NotFound, GONE.to_owned()));
    assert_eq!(
        told(&blind),
        (
            ErrorKind::Unsupported,
            "this server cannot tell where a folder is, so files cannot be saved in it".to_owned()
        )
    );
    assert_untouched(&server, "refused");
    assert_eq!(server.renames(), 0);
}

#[test]
fn a_folder_that_is_not_the_one_the_file_was_opened_from_is_not_saved_into_even_when_forced() {
    let server = with_old();
    forbid_creating(&server);

    for force in [false, true] {
        let error = save_in(&*server, ("/", "/elsewhere"), "a.txt", b"new", ("x", force)).expect_err("another folder");

        assert_eq!(
            told(&error),
            (ErrorKind::Other, OTHER_FOLDER.to_owned()),
            "force: {force}"
        );
    }

    assert_untouched(&server, "refused");
    assert_eq!(server.renames(), 0);
}

#[test]
fn a_folder_or_a_bad_name_is_refused_even_when_forced_with_no_server_call_for_a_bad_name() {
    let server = with_old();
    server.put("folder/x", b"x");
    forbid_creating(&server);

    let folder = save(&server, "folder", b"new", "x", true).expect_err("a folder");
    let before = server.round_trips();
    let long = "x".repeat(256);
    let names = [
        "",
        ".",
        "..",
        "a/b",
        "a\0b",
        "a\\b",
        "x.",
        "x ",
        "C:",
        "a:$DATA",
        "LONGNA~1.TXT",
        long.as_str(),
    ];

    for name in names {
        let error = save(&server, name, b"new", "x", true).expect_err("refused");

        assert_eq!(error.kind(), ErrorKind::InvalidInput, "{name:?}");
    }

    assert_eq!(
        told(&folder),
        (
            ErrorKind::InvalidInput,
            "this is a folder on the server: only regular files are saved".to_owned()
        )
    );
    assert_eq!(
        server.round_trips(),
        before,
        "the server was not asked about a bad name"
    );
    assert_eq!(tree(&server.at("")), ["a.txt", "folder/", "folder/x"]);
    assert_eq!(server.renames(), 0);
}
