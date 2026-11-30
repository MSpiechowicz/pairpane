//! (Unix only: they swap folders for symbolic links, and meet links.)
//!
//! A save never goes through a link: a folder that is not where it was seen ends the save at once, before the temporary file
//! is made, before the old file is set aside, before the new one is put in place and after, and what is a link at the name of
//! the file, or reached through a link the server does not resolve, is refused.

use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::symlink;
use std::sync::Arc;

use pretty_assertions::assert_eq;

use crate::model::EditSaved;
use crate::vfs::{RemoteFs, RemotePath};

use super::super::testing::{read, tree};
use super::down_link_tests::Meddled;
use super::down_swap_stop_tests::counted;
use super::down_swap_tests::{swap_for_victim, with_victim};
use super::replace::OLD_KEPT;
use super::save::OTHER_FOLDER;
use super::save_tests::{forbid_creating, save, save_in, saved, told, with_old};
use super::testing::Fake;
use super::words::SAVE;

const LINK: &str = "this is a link on the server: only regular files are saved";

/// The revision of `/sub/s.txt`, the file a save in `/sub` is of.
fn revision_in_sub(server: &Fake) -> String {
    let path = RemotePath::new("/sub/s.txt").expect("path");

    super::server_revision(&server.lstat(&path).expect("a look").expect("there"))
}

/// Saves "new" over `/sub/s.txt` of `fs` (the folder `/sub` was seen as it is), at the revision the file has in `server`.
fn save_to_sub(fs: &dyn RemoteFs, server: &Fake, force: bool) -> std::io::Result<EditSaved> {
    let revision = revision_in_sub(server);

    save_in(fs, ("/sub", "/sub"), "s.txt", b"new", (&revision, force))
}

/// A server that swaps the folder `sub` for a link to `victim` as it answers the batch of looks number `swapped` (the first,
/// at the start of the save, is 0, then one for each check: before the file is made, before the old one is set aside, before
/// the new one is put in place, and after).
fn swapping_at(server: &Arc<Fake>, swapped: usize) -> Arc<Meddled> {
    let swap = swap_for_victim(server, "sub");

    counted(
        server,
        move |batch| {
            if batch == swapped {
                swap();
            }
        },
        None,
    )
}

fn assert_victim_untouched(server: &Fake) {
    assert_eq!(read(&server.at("victim/s.txt")), b"V", "what the link leads to stays");
    assert_eq!(
        tree(&server.at("victim")),
        ["s.txt"],
        "nothing was made where the link leads"
    );
}

#[test]
fn a_folder_swapped_right_before_the_file_is_made_changes_nothing() {
    let server = with_victim();
    let swapped = swapping_at(&server, 1);

    let error = save_to_sub(&*swapped, &server, false).expect_err("swapped");

    assert_eq!(told(&error), (ErrorKind::Other, SAVE.before.0.to_owned()));
    assert_victim_untouched(&server);
    assert_eq!(tree(&server.at("sub.real")), ["s.txt"], "no temporary file was made");
    assert_eq!(read(&server.at("sub.real/s.txt")), b"s");
    assert_eq!(server.renames(), 0);
}

#[test]
fn a_folder_swapped_right_before_the_old_file_is_set_aside_keeps_it_where_it_is() {
    let server = with_victim();
    let swapped = swapping_at(&server, 2);

    let error = save_to_sub(&*swapped, &server, true).expect_err("swapped");

    assert_eq!(told(&error), (ErrorKind::Other, SAVE.before.0.to_owned()));
    assert_victim_untouched(&server);
    assert_eq!(
        read(&server.at("sub.real/s.txt")),
        b"s",
        "the old file is under its name"
    );
    assert_eq!(server.renames(), 0, "nothing was moved");
}

#[test]
fn a_folder_swapped_during_the_set_aside_puts_back_what_was_moved_through_the_link() {
    let server = with_victim();
    server.switch(|switches| switches.at_rename = Some((1, swap_for_victim(&server, "sub"))));

    let error = save_to_sub(&*server, &server, false).expect_err("swapped");

    assert_eq!(error.kind(), ErrorKind::Other);
    assert!(
        error
            .to_string()
            .starts_with("Kept the old file: the new one could not be put in place"),
        "{error}"
    );
    assert!(error.to_string().ends_with(SAVE.before.0), "{error}");
    assert_victim_untouched(&server);
    assert_eq!(read(&server.at("sub.real/s.txt")), b"s");
    assert_eq!(
        server.renames(),
        2,
        "the set-aside and the put-back; the new file was not put in place"
    );
}

#[test]
fn a_folder_swapped_right_before_the_new_file_is_put_in_place_leaves_the_old_one_aside_and_says_so() {
    let server = with_victim();
    let swapped = swapping_at(&server, 3);

    let error = save_to_sub(&*swapped, &server, false).expect_err("swapped");

    assert_eq!(told(&error), (ErrorKind::Other, OLD_KEPT.to_owned()));
    assert_victim_untouched(&server);
    let names = tree(&server.at("sub.real"));
    let old: Vec<_> = names.iter().filter(|name| name.ends_with(".old")).collect();
    assert_eq!(old.len(), 1, "{names:?}");
    assert_eq!(read(&server.at("sub.real").join(old[0])), b"s");
    assert!(!names.contains(&"s.txt".to_owned()), "{names:?}");
    assert_eq!(server.renames(), 2, "nothing more was moved after the swap was seen");
}

#[test]
fn a_folder_swapped_during_the_rename_into_place_never_puts_the_file_where_the_link_leads() {
    let server = with_victim();
    server.switch(|switches| switches.at_rename = Some((2, swap_for_victim(&server, "sub"))));

    let error = save_to_sub(&*server, &server, false).expect_err("swapped");

    assert_eq!(error.to_string(), OLD_KEPT);
    assert_victim_untouched(&server);
    assert!(
        tree(&server.at("sub.real")).iter().any(|name| name.ends_with(".old")),
        "the old file stays aside"
    );
}

#[test]
fn a_folder_swapped_after_the_file_was_put_in_place_ends_the_save_with_an_error_that_says_so() {
    let server = with_victim();
    let swapped = swapping_at(&server, 4);

    let error = save_to_sub(&*swapped, &server, false).expect_err("swapped");

    assert_eq!(told(&error), (ErrorKind::Other, SAVE.after.0.to_owned()));
    assert_eq!(
        read(&server.at("sub.real/s.txt")),
        b"new",
        "the file is in the folder it was saved in"
    );
    assert_eq!(
        tree(&server.at("sub.real")),
        ["s.txt"],
        "the old file was removed before"
    );
    assert_victim_untouched(&server);
}

#[test]
fn a_folder_swapped_before_a_file_that_is_made_again_is_put_in_place_gets_nothing() {
    let server = with_victim();
    fs::remove_file(server.at("sub/s.txt")).expect("removed");
    let revision = "server-1-0";
    let swapped = swapping_at(&server, 2);

    let error = save_in(&*swapped, ("/sub", "/sub"), "s.txt", b"new", (revision, true)).expect_err("swapped");

    assert_eq!(told(&error), (ErrorKind::Other, SAVE.before.0.to_owned()));
    assert_victim_untouched(&server);
    assert!(!server.at("sub.real/s.txt").exists());
}

#[test]
fn a_rename_that_went_through_a_link_swapped_in_during_it_is_not_taken_for_a_save() {
    let server = with_victim();
    fs::remove_file(server.at("sub/s.txt")).expect("removed");
    server.switch(|switches| switches.at_rename = Some((1, swap_for_victim(&server, "sub"))));

    let error = save_in(&*server, ("/sub", "/sub"), "s.txt", b"new", ("server-1-0", true)).expect_err("not saved");

    assert_eq!(error.kind(), ErrorKind::NotFound);
    assert_victim_untouched(&server);
}

#[test]
fn a_link_at_the_name_is_refused_even_when_forced_and_what_it_leads_to_is_not_touched() {
    let server = with_old();
    server.put("folder/x", b"x");
    symlink("a.txt", server.at("to-file")).expect("link");
    symlink("folder", server.at("to-folder")).expect("link");
    symlink("nowhere", server.at("dangling")).expect("link");
    forbid_creating(&server);

    for name in ["to-file", "to-folder", "dangling"] {
        for force in [false, true] {
            let error = save(&server, name, b"new", "x", force).expect_err("a link");

            assert_eq!(
                told(&error),
                (ErrorKind::InvalidInput, LINK.to_owned()),
                "{name}, force: {force}"
            );
        }
    }

    assert_eq!(read(&server.at("a.txt")), b"old");
    assert_eq!(read(&server.at("folder/x")), b"x");
    assert_eq!(
        fs::read_link(server.at("dangling")).expect("link").to_str(),
        Some("nowhere")
    );
    assert_eq!(
        tree(&server.at("")),
        ["a.txt", "dangling", "folder/", "folder/x", "to-file", "to-folder"]
    );
    assert_eq!((server.renames(), server.removes()), (0, 0));
}

#[test]
fn a_file_swapped_for_a_link_while_the_text_is_written_is_not_set_aside_or_replaced() {
    let server = with_old();
    server.put("victim.txt", b"V");
    let root = server.at("");
    let swap = Arc::new(move || {
        fs::remove_file(root.join("a.txt")).expect("removed");
        symlink(root.join("victim.txt"), root.join("a.txt")).expect("link");
    });
    let revision = super::save_tests::revision_of(&server, "a.txt");
    server.switch(|switches| switches.after_lstat = Some(("/a.txt".to_owned(), swap)));

    let error = save(&server, "a.txt", b"new", &revision, false).expect_err("a link now");

    assert_eq!(told(&error), (ErrorKind::InvalidInput, LINK.to_owned()));
    assert_eq!(read(&server.at("victim.txt")), b"V");
    assert_eq!(
        tree(&server.at("")),
        ["a.txt", "victim.txt"],
        "no temporary file is left"
    );
    assert!(fs::symlink_metadata(server.at("a.txt")).expect("link").is_symlink());
    assert_eq!(server.renames(), 0);
}

#[test]
fn a_folder_the_user_chose_through_a_link_is_saved_in_while_it_is_the_folder_the_file_was_opened_from() {
    let server = Fake::new();
    server.put("real/a.txt", b"old");
    server.put("other/a.txt", b"O");
    symlink(server.at("real"), server.at("chosen")).expect("link");
    let revision = {
        let path = RemotePath::new("/real/a.txt").expect("path");

        super::server_revision(&server.lstat(&path).expect("look").expect("there"))
    };

    saved(save_in(
        &*server,
        ("/chosen", "/real"),
        "a.txt",
        b"new",
        (&revision, false),
    ));
    assert_eq!(read(&server.at("real/a.txt")), b"new");

    // Repointed to another folder: the file is not saved there, forced or not.
    fs::remove_file(server.at("chosen")).expect("link removed");
    symlink(server.at("other"), server.at("chosen")).expect("link");
    forbid_creating(&server);

    for force in [false, true] {
        let error = save_in(&*server, ("/chosen", "/real"), "a.txt", b"mine", (&revision, force)).expect_err("another");

        assert_eq!(
            told(&error),
            (ErrorKind::Other, OTHER_FOLDER.to_owned()),
            "force: {force}"
        );
    }

    assert_eq!(read(&server.at("other/a.txt")), b"O");
    assert_eq!(tree(&server.at("other")), ["a.txt"]);
}

#[test]
fn a_server_that_cannot_resolve_or_read_links_is_not_saved_into_through_one() {
    let lexical = Fake::new();
    lexical.put("real/a.txt", b"old");
    symlink(lexical.at("real"), lexical.at("chosen")).expect("link");
    lexical.switch(|switches| switches.lexical_realpath = true);
    let unreadable = Fake::new();
    unreadable.put("real/a.txt", b"old");
    symlink(unreadable.at("real"), unreadable.at("chosen")).expect("link");
    unreadable.switch(|switches| switches.no_read_link = true);

    let blind = save_in(&*lexical, ("/chosen", "/chosen"), "a.txt", b"new", ("x", true)).expect_err("refused");
    let mute = save_in(&*unreadable, ("/chosen", "/real"), "a.txt", b"new", ("x", true)).expect_err("refused");

    assert_eq!(
        told(&blind),
        (
            ErrorKind::Unsupported,
            "this server does not say where a linked folder really is, so files cannot be saved in it through a link"
                .to_owned()
        )
    );
    assert_eq!(
        told(&mute),
        (
            ErrorKind::Unsupported,
            "this server cannot tell where a link points, so files cannot be saved in a folder through one".to_owned()
        )
    );
    for server in [&lexical, &unreadable] {
        assert_eq!(read(&server.at("real/a.txt")), b"old");
        assert_eq!(tree(&server.at("real")), ["a.txt"]);
    }
}
