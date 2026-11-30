//! A deletion on a server: what it removes, in which order, what it keeps and what it says of what it could not do.

use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use pretty_assertions::assert_eq;

use crate::model::{JobPhase, Outcome};

use super::super::pack_tests::last_progress;
use super::super::testing::{Ended, Rig, pattern, phases, tree};
use super::testing::{Fake, failure, remove, said};

/// A deletion of `names` from the root of `server`, to its end.
pub(super) fn delete(server: &Arc<Fake>, names: &[&str]) -> Ended {
    Rig::new().run(remove(server, "/", names))
}

/// Asserts that `ended` is a job that did all it was asked, and that nothing is left on `server`.
pub(super) fn removed_everything(server: &Fake, ended: &Ended) {
    assert_eq!(ended.outcome, Outcome::Done);
    assert_eq!(ended.errors.len(), 0, "{:?}", said(ended));
    assert_eq!(tree(&server.at("")), Vec::<String>::new(), "what is left");
}

#[test]
fn a_deletion_removes_files_and_folders_with_what_is_in_them_and_counts_each_as_one_item() {
    let server = Fake::new();
    server.put("docs/a.txt", b"alpha");
    server.put("docs/deep/b.bin", &pattern(300_000));
    server.put("c.txt", b"c");
    fs::create_dir(server.at("empty")).expect("folder");
    let mut rig = Rig::new();

    let ended = rig.run(remove(&server, "/", &["docs", "c.txt", "empty"]));

    removed_everything(&server, &ended);
    assert_eq!((server.removes(), server.rmdirs()), (3, 3));
    assert_eq!(last_progress(&rig), (0, 0, 6, 6), "every entry is one item of no bytes");
    assert_eq!(
        phases(&rig)
            .into_iter()
            .filter(|phase| matches!(phase, JobPhase::Scanning | JobPhase::Removing))
            .collect::<Vec<_>>(),
        [JobPhase::Scanning, JobPhase::Removing]
    );
}

#[test]
fn a_folder_is_removed_only_when_nothing_is_in_it_any_more() {
    let server = Fake::new();
    server.put("d/e/f.txt", b"f");
    server.put("d/g.txt", b"g");
    let seen = Arc::new(AtomicUsize::new(usize::MAX));
    let (folder, log) = (server.at("d"), Arc::clone(&seen));

    // The last removal is the folder `d`: what was in it, folders included, is gone by then.
    server.switch(|switches| {
        switches.at_remove = Some((
            4,
            Arc::new(move || {
                log.store(fs::read_dir(&folder).expect("folder").count(), Ordering::SeqCst);
            }),
        ));
    });

    let ended = delete(&server, &["d"]);

    assert_eq!(ended.errors.len(), 0, "{:?}", said(&ended));
    assert_eq!(seen.load(Ordering::SeqCst), 0);
    assert_eq!((server.removes(), server.rmdirs()), (2, 2));
    assert_eq!(tree(&server.at("")), Vec::<String>::new());
}

#[test]
fn an_item_that_is_gone_is_reported_alone_and_the_rest_is_removed() {
    let server = Fake::new();
    server.put("a.txt", b"a");

    let ended = delete(&server, &["missing", "a.txt"]);

    assert_eq!(ended.outcome, Outcome::Done);
    assert_eq!(said(&ended), ["This item or its folder no longer exists."]);
    assert_eq!(ended.errors[0].path, "missing");
    assert_eq!(tree(&server.at("")), Vec::<String>::new());
}

#[test]
fn an_item_that_is_gone_when_its_removal_is_asked_for_is_noted_and_the_job_goes_on() {
    let server = Fake::new();
    server.put("a.txt", b"a");
    fs::create_dir(server.at("empty")).expect("folder");
    server.switch(|switches| switches.remove_finds_nothing = true);

    let ended = delete(&server, &["a.txt", "empty"]);

    assert_eq!(ended.outcome, Outcome::Done);
    assert_eq!(
        said(&ended),
        [
            "It was already gone from the server",
            "It was already gone from the server"
        ]
    );
    assert_eq!((server.removes(), server.rmdirs()), (1, 1), "each was asked for once");
}

#[test]
fn names_that_are_not_plain_names_of_a_server_are_skipped_and_counted_and_keep_their_folder() {
    let server = Fake::new();
    server.put("d/a.txt", b"a");
    server.switch(|switches| {
        switches.extra_entries = vec![("x/y".to_owned(), crate::vfs::RemoteKind::File)];
    });

    let ended = delete(&server, &["d"]);

    assert_eq!(ended.outcome, Outcome::Done);
    assert_eq!(ended.skipped, 1);
    assert_eq!(
        said(&ended),
        Vec::<String>::new(),
        "a folder kept for that is not reported again"
    );
    assert_eq!(tree(&server.at("")), ["d/"]);
    assert_eq!(server.rmdirs(), 0, "the folder was not even asked for");
}

#[test]
fn a_folder_that_got_something_new_is_kept_and_says_so() {
    let server = Fake::new();
    server.put("d/a.txt", b"a");
    let new = server.at("d/new.txt");

    // The scan lists the folder, then the removal, and then it is looked at for what is left of it.
    server.switch(|switches| {
        switches.at_listing = Some((3, Arc::new(move || fs::write(&new, b"new").expect("file"))));
    });

    let ended = delete(&server, &["d"]);

    assert_eq!(said(&ended), ["Kept the folder: something new is in it"]);
    assert_eq!(ended.errors[0].path, "d");
    assert_eq!(tree(&server.at("")), ["d/", "d/new.txt"]);
    assert_eq!(server.rmdirs(), 0);
}

#[test]
fn an_item_that_fails_is_reported_alone_and_keeps_the_folders_above_it_without_another_word() {
    let server = Fake::new();
    server.put("d/e/a.txt", b"a");
    server.put("z.txt", b"z");
    server.switch(|switches| {
        switches.remove_errors = [Some(std::io::ErrorKind::PermissionDenied)].into();
    });

    let ended = delete(&server, &["d", "z.txt"]);

    assert_eq!(ended.outcome, Outcome::Done);
    assert_eq!(said(&ended), ["It may still be on the server: permission denied"]);
    assert_eq!(ended.errors[0].path, "d/e/a.txt");
    assert_eq!(
        tree(&server.at("")),
        ["d/", "d/e/", "d/e/a.txt"],
        "z.txt is gone, d is kept"
    );
    assert_eq!(server.rmdirs(), 0);
}

#[test]
fn a_folder_the_server_refuses_to_remove_is_reported_and_what_was_in_it_is_gone() {
    let server = Fake::new();
    server.put("d/a.txt", b"a");
    server.switch(|switches| switches.fail_remove_dir = true);

    let ended = delete(&server, &["d"]);

    assert_eq!(
        said(&ended),
        ["It may still be on the server: the server refused to remove it"]
    );
    assert_eq!(ended.errors[0].path, "d");
    assert_eq!(tree(&server.at("")), ["d/"]);
}

#[test]
fn a_folder_that_cannot_be_looked_at_again_is_reported_and_kept() {
    let server = Fake::new();
    server.put("d/a.txt", b"a");
    server.switch(|switches| switches.fail_listings_from = Some(3));

    let ended = delete(&server, &["d"]);

    assert_eq!(
        said(&ended),
        [
            "What is left in the folder could not be listed, so it stays on the server: the server could not list the folder"
        ]
    );
    assert_eq!(tree(&server.at("")), ["d/"]);
}

#[test]
fn folders_that_pass_the_limit_fail_the_job_and_remove_nothing() {
    let server = Fake::new();
    for number in 0..10 {
        server.put(&format!("d/{number}.txt"), b"x");
    }
    let before = tree(&server.at(""));

    let limited = |held: usize| Rig::hooked(|hooks| hooks.walk_limits = Some((held, usize::MAX, usize::MAX)));
    let refused = limited(9).run(remove(&server, "/", &["d"]));

    assert_eq!(
        failure(&refused),
        "the folder on the server is too large to delete at once"
    );
    assert_eq!(tree(&server.at("")), before, "nothing was removed");
    assert_eq!((server.removes(), server.rmdirs()), (0, 0));

    let allowed = limited(10).run(remove(&server, "/", &["d"]));

    removed_everything(&server, &allowed);
}

#[test]
fn a_server_that_cannot_say_where_a_folder_is_refuses_the_deletion_and_removes_nothing() {
    let server = Fake::new();
    server.put("a.txt", b"a");
    server.switch(|switches| switches.no_realpath = true);

    let ended = delete(&server, &["a.txt"]);

    assert_eq!(
        failure(&ended),
        "this server cannot tell where a folder is, so its items cannot be deleted"
    );
    assert_eq!(tree(&server.at("")), ["a.txt"]);
    assert_eq!(server.removes(), 0);
}

#[test]
fn a_folder_of_the_items_that_is_a_file_or_gone_refuses_the_deletion() {
    let server = Fake::new();
    server.put("f.txt", b"f");

    let file = Rig::new().run(remove(&server, "/f.txt", &["x"]));
    let none = Rig::new().run(remove(&server, "/nowhere", &["x"]));

    assert_eq!(failure(&file), "the items are not in a folder on the server");
    assert_eq!(failure(&none), "This item or its folder no longer exists.");
    assert_eq!(tree(&server.at("")), ["f.txt"]);
}

// Linux only: a path of a thousand names is longer than what macOS and Windows accept.
#[cfg(target_os = "linux")]
#[test]
fn folders_nested_deeper_than_a_job_accepts_are_reported_once_and_kept_with_their_parents() {
    let server = Fake::new();
    let way = "a/".repeat(1_030);

    server.put(&format!("{way}f.txt"), b"x");
    // The cost under test is not of a server that resolves links one by one.
    server.switch(|switches| switches.lexical_realpath = true);

    let ended = delete(&server, &["a"]);

    assert_eq!(said(&ended), ["the folders are nested too deeply"]);
    assert_eq!(ended.errors[0].path.matches('/').count(), 1_024);
    assert_eq!((server.removes(), server.rmdirs()), (0, 0));
    assert_eq!(tree(&server.at("")).len(), 1_031, "everything is still there");
}
