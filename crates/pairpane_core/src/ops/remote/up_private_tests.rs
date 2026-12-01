//! A private file (a mode with no permission for the group or others) that goes to a server which makes files with its own
//! permissions and does not take the mode: the item fails and the copy is removed, where a server that makes the file
//! private from the start (SFTP) keeps it, as before. Other files are copied and told of as before.

use std::fs;
use std::os::unix::fs::PermissionsExt;

use pretty_assertions::assert_eq;

use crate::model::{OpKind, Outcome};

use super::super::testing::{Rig, put, read, temp, tree};
use super::testing::{Fake, said, send};
use super::words::NOT_KEPT_PRIVATE;

const NOT_KEPT: &str = "It was copied, but the server did not take its permissions or time";

/// The files `private.txt` (`0o600`) and `open.txt` (`0o644`) of a local folder.
fn two_files() -> tempfile::TempDir {
    let local = temp();

    put(local.path(), "private.txt", b"secret");
    put(local.path(), "open.txt", b"plain");
    fs::set_permissions(local.path().join("private.txt"), fs::Permissions::from_mode(0o600)).expect("mode");
    fs::set_permissions(local.path().join("open.txt"), fs::Permissions::from_mode(0o644)).expect("mode");

    local
}

#[test]
fn a_private_file_the_server_cannot_keep_private_fails_its_item_and_is_removed() {
    for kind in [OpKind::Copy, OpKind::Move] {
        let local = two_files();
        let server = Fake::new();

        server.switch(|switches| {
            switches.open_files = true;
            switches.refuse_setstat = true;
        });

        let ended = send(
            &mut Rig::new(),
            kind,
            &server,
            local.path(),
            &["private.txt", "open.txt"],
        );

        assert_eq!(ended.outcome, Outcome::Done, "{kind:?}");

        let mut told = said(&ended);

        told.sort();

        assert_eq!(told, [NOT_KEPT, NOT_KEPT_PRIVATE], "{kind:?}");
        assert_eq!(
            tree(&server.at("")),
            ["open.txt"],
            "{kind:?}: nothing of the private file is left"
        );
        assert_eq!(
            read(&local.path().join("private.txt")),
            b"secret",
            "{kind:?}: the original stays"
        );
    }
}

#[test]
fn a_private_file_goes_where_the_server_made_it_private_or_took_the_mode() {
    // The server makes the file with the mode that was asked, so there is nothing to keep private: told of as before.
    let local = two_files();
    let server = Fake::new();

    server.switch(|switches| switches.refuse_setstat = true);

    let ended = send(
        &mut Rig::new(),
        OpKind::Copy,
        &server,
        local.path(),
        &["private.txt", "open.txt"],
    );

    assert_eq!(ended.outcome, Outcome::Done);
    assert_eq!(said(&ended), [NOT_KEPT, NOT_KEPT]);
    assert_eq!(tree(&server.at("")), ["open.txt", "private.txt"]);

    // The server makes files open and takes the mode: the file is private, and nothing is told of.
    let local = two_files();
    let server = Fake::new();

    server.switch(|switches| switches.open_files = true);

    let ended = send(
        &mut Rig::new(),
        OpKind::Copy,
        &server,
        local.path(),
        &["private.txt", "open.txt"],
    );

    assert_eq!(said(&ended), Vec::<String>::new());
    assert_eq!(
        fs::metadata(server.at("private.txt"))
            .expect("file")
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
}

#[test]
fn a_private_file_is_refused_before_it_is_made_for_a_server_known_not_to_take_a_mode() {
    let local = two_files();
    let server = Fake::new();

    server.switch(|switches| {
        switches.open_files = true;
        switches.refuse_setstat = true;
        switches.mode_known_unsettable = true;
    });

    let ended = send(
        &mut Rig::new(),
        OpKind::Copy,
        &server,
        local.path(),
        &["private.txt", "open.txt"],
    );

    assert_eq!(ended.outcome, Outcome::Done);

    let mut told = said(&ended);

    told.sort();

    assert_eq!(told, [NOT_KEPT, NOT_KEPT_PRIVATE]);
    assert_eq!(tree(&server.at("")), ["open.txt"]);

    // Only the open file was made on the server: the same as when it is the only item.
    let alone = Fake::new();

    alone.switch(|switches| {
        switches.open_files = true;
        switches.refuse_setstat = true;
        switches.mode_known_unsettable = true;
    });
    send(&mut Rig::new(), OpKind::Copy, &alone, local.path(), &["open.txt"]);

    assert_eq!(
        server.writers(),
        alone.writers(),
        "a file was made for the private item"
    );
}
