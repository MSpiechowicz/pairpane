//! A private file (a mode with no permission for the group or others) uploaded to FTP: a server that does not take the mode
//! (no `SITE CHMOD`) cannot keep it private, so its item fails and the
//! copy is removed, while other files go on as they did, told of as not kept. A server that takes the mode keeps it.

use std::fs;
use std::os::unix::fs::PermissionsExt;

use pairpane_core::model::{OpKind, Outcome, RemoteProtocol};
use pretty_assertions::assert_eq;

use super::jobs::{Jobs, NOT_KEPT, assert_only_not_kept, settled};
use super::upload::make_data;
use super::{Ftp, FtpSettings};
use crate::tests::up_rig::set_mode;

const NOT_KEPT_PRIVATE: &str = "Not copied: the server cannot keep this private file private";

fn mode_on_server(ftp: &Ftp, name: &str) -> u32 {
    fs::metadata(ftp.server.root().join("data").join(name))
        .expect("metadata")
        .permissions()
        .mode()
        & 0o777
}

/// What a job told of its items, by name, in name order.
fn told(ended: &crate::tests::down_rig::Ended) -> Vec<(&str, &str)> {
    let mut told: Vec<_> = ended
        .errors
        .iter()
        .map(|item| (item.path.as_str(), item.error.message.as_str()))
        .collect();

    told.sort_unstable();

    told
}

#[test]
fn a_private_file_is_not_copied_to_a_server_that_cannot_keep_it_private_and_other_files_are() {
    let ftp = Ftp::new(FtpSettings {
        chmod: false,
        ..FtpSettings::default()
    });
    let jobs = Jobs::new();

    set_mode(&jobs.put_local("private.txt", b"secret"), 0o600);
    set_mode(&jobs.put_local("shared.txt", b"hello"), 0o644);

    make_data(&ftp);

    let fs = ftp.fs(RemoteProtocol::Ftps);
    let ended = jobs.run(jobs.upload(OpKind::Copy, &fs, "/data", &["private.txt", "shared.txt"]));

    assert_eq!(ended.outcome, Outcome::Done);
    assert_eq!(
        told(&ended),
        [("private.txt", NOT_KEPT_PRIVATE), ("shared.txt", NOT_KEPT)]
    );
    // The copy of the private file is removed (in the background), and the other stays.
    settled(&ftp.server.root().join("data"), &["shared.txt"]);
    assert_eq!(
        fs::read(ftp.server.root().join("data/shared.txt")).expect("file"),
        b"hello"
    );
    assert_eq!(
        fs::read(jobs.local("private.txt")).expect("file"),
        b"secret",
        "the original stays"
    );
}

#[test]
fn a_private_file_is_kept_private_by_a_server_that_takes_the_mode() {
    let ftp = Ftp::offered();
    let jobs = Jobs::new();

    set_mode(&jobs.put_local("private.txt", b"secret"), 0o600);

    make_data(&ftp);

    let fs = ftp.fs(RemoteProtocol::Ftps);
    let ended = jobs.run(jobs.upload(OpKind::Copy, &fs, "/data", &["private.txt"]));

    assert_only_not_kept(&ended, &["private.txt"]);
    assert_eq!(mode_on_server(&ftp, "private.txt"), 0o600);
    assert_eq!(
        fs::read(ftp.server.root().join("data/private.txt")).expect("file"),
        b"secret"
    );
}

#[test]
fn a_private_file_in_a_folder_whose_name_a_server_may_misread_is_copied_and_kept_private() {
    // `SITE CHMOD` is given the name of the temporary file alone, from the folder above it (entered with `CWD`), so what the
    // folder's name holds does not matter: the mode is set, and the file is private.
    for folder in [
        "data/odd*dir",
        "data/odd[1]",
        "data/Photos [2020]",
        "data/odd?dir",
        "data/odd{a,b}",
        "data/two  spaces",
        "data/ lead",
    ] {
        let ftp = Ftp::offered();
        let jobs = Jobs::new();

        make_data(&ftp);
        fs::create_dir(ftp.server.root().join(folder)).expect("folder");
        set_mode(&jobs.put_local("private.txt", b"secret"), 0o600);

        let fs = ftp.fs(RemoteProtocol::Ftps);
        let ended = jobs.run(jobs.upload(OpKind::Copy, &fs, &format!("/{folder}"), &["private.txt"]));

        assert_only_not_kept(&ended, &["private.txt"]);
        assert_eq!(
            fs::metadata(ftp.server.root().join(folder).join("private.txt"))
                .expect("metadata")
                .permissions()
                .mode()
                & 0o777,
            0o600,
            "{folder}"
        );
        assert_eq!(
            fs::read(ftp.server.root().join(folder).join("private.txt")).expect("file"),
            b"secret",
            "{folder}"
        );
    }
}
