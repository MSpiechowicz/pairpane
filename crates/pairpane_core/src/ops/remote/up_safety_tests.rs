//! An upload must not be turned against this computer or the server by what the two are: a server that is this computer's own
//! folder, one that cannot say where its folders are, a target that is not a folder.

use std::fs;

use pretty_assertions::assert_eq;

use crate::model::OpKind;

use super::super::testing::{Rig, put, read, temp, tree};
use super::testing::{Fake, failure, said, send, upload};

#[test]
fn the_same_folder_is_refused_before_anything_is_written() {
    for kind in [OpKind::Copy, OpKind::Move] {
        let local = temp();
        put(local.path(), "a.txt", b"mine");
        let server = Fake::over(local.path());

        let ended = send(&mut Rig::new(), kind, &server, local.path(), &["a.txt"]);

        assert_eq!(
            failure(&ended),
            "the folder of the items is the target folder",
            "{kind:?}"
        );
        assert_eq!(
            tree(local.path()),
            ["a.txt"],
            "{kind:?}: no probe is left and nothing was touched"
        );
        assert_eq!(read(&local.path().join("a.txt")), b"mine");
    }
}

#[test]
fn a_folder_is_not_copied_into_itself_and_nothing_is_written_into_it() {
    for kind in [OpKind::Copy, OpKind::Move] {
        let local = temp();
        put(local.path(), "d/x.txt", b"x");
        fs::create_dir(local.path().join("d/in")).expect("folder");
        let server = Fake::over(&local.path().join("d/in"));

        let ended = send(&mut Rig::new(), kind, &server, local.path(), &["d"]);

        assert_eq!(
            failure(&ended),
            "a folder cannot be copied or moved into itself",
            "{kind:?}"
        );
        assert_eq!(tree(local.path()), ["d/", "d/in/", "d/x.txt"], "{kind:?}");
    }
}

#[test]
fn a_server_that_cannot_say_where_a_folder_is_gets_nothing_not_even_a_copy() {
    for kind in [OpKind::Copy, OpKind::Move] {
        let local = temp();
        put(local.path(), "a.txt", b"a");
        let server = Fake::new();
        server.switch(|switches| switches.no_realpath = true);

        let ended = send(&mut Rig::new(), kind, &server, local.path(), &["a.txt"]);

        assert_eq!(
            failure(&ended),
            "this server cannot tell where a folder is, so files cannot be copied to it",
            "{kind:?}"
        );
        assert_eq!(tree(&server.at("")), Vec::<String>::new(), "{kind:?}: not even a probe");
        assert_eq!(tree(local.path()), ["a.txt"], "{kind:?}");
    }
}

#[test]
fn a_target_that_is_not_a_folder_or_is_not_there_fails_the_job_and_changes_nothing() {
    let local = temp();
    put(local.path(), "a.txt", b"a");
    let server = Fake::new();
    server.put("file", b"not a folder");

    let not_there = Rig::new().run(upload(OpKind::Copy, &server, "/missing", local.path(), &["a.txt"]));
    let a_file = Rig::new().run(upload(OpKind::Copy, &server, "/file", local.path(), &["a.txt"]));

    assert_eq!(failure(&not_there), "it no longer exists");
    assert_eq!(failure(&a_file), "the target is not a folder on the server");
    assert_eq!(tree(&server.at("")), ["file"]);
}

#[cfg(unix)]
mod links {
    use std::fs;

    use pretty_assertions::assert_eq;

    use super::super::super::testing::{Rig, put, temp, tree};
    use super::super::testing::{Fake, failure, upload};
    use crate::model::OpKind;

    /// A server with the folder `real` and a link `chosen` to it, as the user chose it for the job.
    fn with_chosen_link() -> std::sync::Arc<Fake> {
        let server = Fake::new();
        fs::create_dir(server.at("real")).expect("folder");
        std::os::unix::fs::symlink(server.at("real"), server.at("chosen")).expect("link");

        server
    }

    #[test]
    fn a_server_that_follows_no_link_to_say_where_a_folder_is_is_not_uploaded_to_through_one() {
        let local = temp();
        put(local.path(), "a.txt", b"a");
        let server = with_chosen_link();
        server.switch(|switches| switches.lexical_realpath = true);

        let ended = Rig::new().run(upload(OpKind::Copy, &server, "/chosen", local.path(), &["a.txt"]));

        assert_eq!(
            failure(&ended),
            "this server does not say where a linked folder really is, so files cannot be copied into it through a link"
        );
        assert_eq!(tree(&server.at("real")), Vec::<String>::new());
    }

    #[test]
    fn a_server_that_cannot_say_where_a_link_points_is_not_uploaded_to_through_one() {
        for kind in [OpKind::Copy, OpKind::Move] {
            let local = temp();
            put(local.path(), "a.txt", b"a");
            let server = with_chosen_link();
            server.switch(|switches| switches.no_read_link = true);

            let ended = Rig::new().run(upload(kind, &server, "/chosen", local.path(), &["a.txt"]));

            assert_eq!(
                failure(&ended),
                "this server cannot tell where a link points, so files cannot be copied into a folder through one",
                "{kind:?}"
            );
            assert_eq!(tree(&server.at("real")), Vec::<String>::new(), "{kind:?}");
        }
    }

    #[test]
    fn a_link_the_user_chose_for_the_target_is_uploaded_through() {
        for kind in [OpKind::Copy, OpKind::Move] {
            let local = temp();
            put(local.path(), "in/b.txt", b"b");
            put(local.path(), "a.txt", b"a");
            let server = with_chosen_link();

            let ended = Rig::new().run(upload(kind, &server, "/chosen", local.path(), &["a.txt", "in"]));

            assert_eq!(ended.errors.len(), 0, "{kind:?}: {:?}", ended.errors);
            assert_eq!(tree(&server.at("real")), ["a.txt", "in/", "in/b.txt"], "{kind:?}");
        }
    }
}

/// A server on Windows reads `\` as a separator, so a name of this computer that holds one leads out of the folder it is put in.
/// Unix is where such a name can exist, and where the test can be made.
#[cfg(unix)]
mod backslash {
    use super::{Fake, OpKind, Rig, assert_eq, fs, put, said, send, temp, tree};

    const REFUSED: &str = "This name cannot be used on a server: it holds a backslash";

    #[test]
    fn a_name_with_a_backslash_is_refused_whatever_it_is_and_nothing_is_made_outside_the_folder() {
        for kind in [OpKind::Copy, OpKind::Move] {
            let sandbox = temp();
            let local = temp();
            put(local.path(), "a\\..\\..\\x", b"a file");
            put(local.path(), "d\\..\\..\\y/f.txt", b"in a folder");
            put(local.path(), "nest/in\\..\\..\\..\\z", b"below a folder");
            put(local.path(), "ok.txt", b"fine");
            fs::create_dir(sandbox.path().join("srv")).expect("folder");
            let server = Fake::over(&sandbox.path().join("srv"));
            server.switch(|switches| switches.backslash_separator = true);
            let before = tree(local.path());

            let ended = send(
                &mut Rig::new(),
                kind,
                &server,
                local.path(),
                &["a\\..\\..\\x", "d\\..\\..\\y", "nest", "ok.txt"],
            );

            assert_eq!(said(&ended), [REFUSED; 3], "{kind:?}");
            assert_eq!(
                tree(sandbox.path()),
                ["srv/", "srv/nest/", "srv/ok.txt"],
                "{kind:?}: nothing was made above the folder, nor under the odd names"
            );
            let kept: Vec<String> = before
                .iter()
                .filter(|name| kind == OpKind::Copy || !name.starts_with("ok.txt"))
                .cloned()
                .collect();
            assert_eq!(tree(local.path()), kept, "{kind:?}: what was refused stays here");
        }
    }
}
