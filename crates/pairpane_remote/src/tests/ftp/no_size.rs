//! A server with no `MLST` whose `SIZE` answers `502` (it has no such command): a copy from it works, as the engine's look at the
//! probe it laid (only to tell that the target folder is the server's) is not answered; what would change the server on the
//! strength of such a look still fails, as there is no telling whether the name is taken.

use std::fs;
use std::io::ErrorKind;

use pairpane_core::model::{OpKind, Outcome, RemoteProtocol};
use pretty_assertions::assert_eq;

use super::hostile::site;
use super::jobs::Jobs;
use super::upload_hostile::count;
use crate::test_server::ftp::Script;
use crate::tests::path;

fn without_size() -> Script {
    Script::new()
        .features(&["EPSV", "SIZE", "MDTM"])
        .reply("SIZE", "502 Not implemented")
        .listing("-rw-r--r-- 1 u g 5 Jan 01 2024 a.txt\r\n")
        .file(b"hello".to_vec())
}

#[test]
fn a_copy_from_a_server_that_does_not_do_size_works() {
    let (client, server, _fs) = site(without_size());
    let fs = client.fs_on(RemoteProtocol::Ftp, server.port());
    let jobs = Jobs::new();
    let ended = jobs.run(jobs.download(OpKind::Copy, &fs, "/", &["a.txt"]));

    assert_eq!(ended.outcome, Outcome::Done, "{:?}", ended.errors);
    assert_eq!(ended.errors.len(), 0);
    assert_eq!(fs::read(jobs.local("a.txt")).expect("file"), b"hello");
    assert!(
        count(&server, "SIZE") > 0,
        "the probe was asked about: {:?}",
        server.commands()
    );
}

#[test]
fn what_changes_such_a_server_still_fails_for_what_it_does_not_tell() {
    let (_client, server, fs) = site(without_size());

    for error in [
        fs.create_new(&path("/new.bin"), 0o600)
            .map(|_| ())
            .expect_err("not made"),
        fs.rename(&path("/a.txt"), &path("/b.txt")).expect_err("not renamed"),
    ] {
        assert_eq!(error.kind(), ErrorKind::Unsupported);
    }

    assert_eq!(
        count(&server, "STOR") + count(&server, "RNFR") + count(&server, "RNTO"),
        0,
        "{:?}",
        server.commands()
    );
}
