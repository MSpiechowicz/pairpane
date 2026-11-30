//! (Unix only: they swap folders for symbolic links.)
//!
//! A file is put in place in the folder the walk went to, however the server answers where a folder is: a folder swapped for
//! a link while the job runs is found by looking at each folder on the way (a server that only cleans a path would not
//! say), and a file that went to another folder is reported, with its original kept.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use pretty_assertions::assert_eq;

use crate::model::{Answer, OpKind};

use super::super::testing::{Rig, long_ago, modified, put, read, set_times, temp, tree};
use super::down_swap_tests::{swap_for_victim, with_victim};
use super::testing::{Fake, answered, failure, said, upload};

/// What an upload says of a file that was not put in place because its folder is not where the walk went.
pub(super) const FOLDER_CHANGED: &str =
    "The folder on the server changed while it was copied to, so the file was not put there";

/// What an upload says as a whole when it ends because a folder of the server was seen to be swapped.
pub(super) const COPY_STOPPED: &str =
    "Stopped: the folder on the server changed during the copy; nothing more was written to the server";

/// What a move says of a file that was put in another folder.
pub(super) const WENT_ELSEWHERE: &str =
    "Kept the original: the folder on the server changed while a file was put in it; the file may be in another folder";

/// A folder of this computer with the file `n.txt`.
fn one_file() -> tempfile::TempDir {
    let local = temp();
    put(local.path(), "n.txt", b"new");

    local
}

#[test]
fn the_target_folder_swapped_for_a_link_during_the_job_gets_nothing_and_keeps_the_original() {
    for lexical in [true, false] {
        for kind in [OpKind::Copy, OpKind::Move] {
            let server = with_victim();
            let local = one_file();

            server.switch(|switches| {
                switches.lexical_realpath = lexical;
                switches.at_first_write = Some(swap_for_victim(&server, "sub"));
            });

            let ended = Rig::new().run(upload(kind, &server, "/sub", local.path(), &["n.txt"]));

            assert_eq!(said(&ended), [FOLDER_CHANGED], "lexical: {lexical}, {kind:?}");
            assert_eq!(read(&server.at("victim/s.txt")), b"V", "what the link leads to stays");
            assert_eq!(
                tree(&server.at("victim")),
                ["s.txt"],
                "nothing was put where the link leads"
            );
            assert_eq!(read(&local.path().join("n.txt")), b"new", "the original stays");
        }
    }
}

#[test]
fn a_folder_of_the_tree_swapped_for_a_link_before_its_file_is_put_in_place_gets_nothing() {
    let server = with_victim();
    let local = temp();
    put(local.path(), "tree/inner/n.txt", b"new");
    server.switch(|switches| switches.at_first_write = Some(swap_for_victim(&server, "tree")));

    let ended = Rig::new().run(upload(OpKind::Move, &server, "/", local.path(), &["tree"]));

    assert_eq!(said(&ended)[0], FOLDER_CHANGED);
    assert_eq!(tree(&server.at("victim")), ["s.txt"]);
    assert_eq!(read(&local.path().join("tree/inner/n.txt")), b"new");
}

#[test]
fn a_folder_is_not_made_in_a_folder_that_was_swapped_for_a_link_before_it() {
    for kind in [OpKind::Copy, OpKind::Move] {
        let server = with_victim();
        let local = temp();
        // `a.txt` goes first (a name sorts before `sub`): the swap is made when it is written.
        put(local.path(), "tree/a.txt", b"new");
        put(local.path(), "tree/sub/n.txt", b"new");
        server.switch(|switches| switches.at_first_write = Some(swap_for_victim(&server, "tree")));

        let ended = Rig::new().run(upload(kind, &server, "/", local.path(), &["tree"]));

        assert_eq!(said(&ended)[0], FOLDER_CHANGED, "{kind:?}");
        assert_eq!(
            tree(&server.at("victim")),
            ["s.txt"],
            "{kind:?}: no folder was made where the link leads"
        );
        assert_eq!(read(&local.path().join("tree/sub/n.txt")), b"new", "{kind:?}");
    }
}

#[test]
fn a_replacement_in_a_folder_swapped_for_a_link_moves_the_old_file_nowhere() {
    let server = with_victim();
    let local = temp();
    put(local.path(), "s.txt", b"new");
    server.switch(|switches| switches.at_first_write = Some(swap_for_victim(&server, "sub")));
    let request = upload(OpKind::Copy, &server, "/sub", local.path(), &["s.txt"]);

    let (_, ended) = answered(&mut Rig::new(), request, Answer::Overwrite);

    assert_eq!(said(&ended), [FOLDER_CHANGED]);
    assert_eq!(
        read(&server.at("victim/s.txt")),
        b"V",
        "the file behind the link is not set aside or replaced"
    );
    assert_eq!(tree(&server.at("victim")), ["s.txt"]);
    assert_eq!(read(&server.at("sub.real/s.txt")), b"s", "the old file was not touched");
}

#[test]
fn a_file_put_in_a_folder_that_was_swapped_for_a_link_right_after_is_reported_and_its_original_kept() {
    let server = with_victim();
    let local = one_file();
    // A file of the same name and size where the link leads, so that nothing but where the folder is tells it from ours.
    server.put("victim/n.txt", b"NEW");

    server.switch(|switches| switches.after_rename = Some(swap_for_victim(&server, "sub")));
    let ended = Rig::new().run(upload(OpKind::Move, &server, "/sub", local.path(), &["n.txt"]));

    assert_eq!(said(&ended), [WENT_ELSEWHERE]);
    assert_eq!(read(&server.at("victim/n.txt")), b"NEW");
    assert_eq!(
        read(&server.at("sub.real/n.txt")),
        b"new",
        "it is in the folder where it was put"
    );
    assert_eq!(read(&local.path().join("n.txt")), b"new", "the original stays");
}

/// A server with `s.txt` in `real/` and `vroot/`.
fn with_two_roots() -> Arc<Fake> {
    let server = Fake::new();

    for root in ["real", "vroot"] {
        server.put(&format!("{root}/inbox/s.txt"), &root.as_bytes()[..1]);
        set_times(&server.at(&format!("{root}/inbox/s.txt")), long_ago());
    }

    server
}

/// Makes the link `link` lead to `to` instead of where it led.
fn repoint(link: &Path, to: &Path) {
    fs::remove_file(link).expect("link removed");
    std::os::unix::fs::symlink(to, link).expect("repointed");
}

/// Moves the folder `name` of `root` aside and puts a link to `to` in its place.
fn swap_for_link_to(root: PathBuf, name: &'static str, to: &'static str) -> Arc<dyn Fn() + Send + Sync> {
    Arc::new(move || {
        let (folder, aside) = (root.join(name), root.join(format!("{name}.real")));

        fs::rename(&folder, aside).expect("moved aside");
        std::os::unix::fs::symlink(root.join(to), folder).expect("link");
    })
}

#[test]
fn a_link_the_user_chose_for_the_target_that_is_repointed_during_the_job_gets_nothing() {
    let server = with_two_roots();
    let root = server.at("");
    let local = one_file();

    std::os::unix::fs::symlink(root.join("real"), root.join("chosen")).expect("link");
    server.switch(|switches| {
        switches.at_first_write = Some(Arc::new(move || repoint(&root.join("chosen"), &root.join("vroot"))));
    });

    let ended = Rig::new().run(upload(OpKind::Move, &server, "/chosen/inbox", local.path(), &["n.txt"]));

    assert_eq!(said(&ended), [FOLDER_CHANGED]);
    assert_eq!(tree(&server.at("vroot")), ["inbox/", "inbox/s.txt"]);
    assert_eq!(read(&local.path().join("n.txt")), b"new");
}

#[test]
fn a_folder_above_the_target_swapped_for_a_link_during_the_job_gets_nothing() {
    for lexical in [true, false] {
        let server = with_two_roots();
        let root = server.at("");
        let local = one_file();

        fs::rename(root.join("real"), root.join("team")).expect("moved");
        server.switch(|switches| {
            switches.lexical_realpath = lexical;
            switches.at_first_write = Some(swap_for_link_to(root, "team", "vroot"));
        });

        let ended = Rig::new().run(upload(OpKind::Copy, &server, "/team/inbox", local.path(), &["n.txt"]));

        assert_eq!(said(&ended), [FOLDER_CHANGED], "lexical: {lexical}");
        assert_eq!(
            tree(&server.at("vroot")),
            ["inbox/", "inbox/s.txt"],
            "lexical: {lexical}"
        );
    }
}

#[test]
fn a_folder_the_job_made_that_is_swapped_for_a_link_is_not_given_its_mode_and_time() {
    let server = with_victim();
    let local = temp();
    put(local.path(), "d/n.txt", b"new");
    set_times(&local.path().join("d"), long_ago());
    let victim_time = modified(&server.at("victim"));

    server.switch(|switches| switches.after_rename = Some(swap_for_victim(&server, "d")));
    let ended = Rig::new().run(upload(OpKind::Copy, &server, "/", local.path(), &["d"]));

    assert_eq!(failure(&ended), COPY_STOPPED);
    assert_eq!(ended.errors.len(), 1, "{:?}", said(&ended));
    assert!(said(&ended)[0].starts_with("The folder was copied, but it was not given its permissions or time"));
    assert_eq!(tree(&server.at("victim")), ["s.txt"]);
    assert_eq!(modified(&server.at("victim")), victim_time);
}
