//! A private file uploaded to a server that has said it cannot give a mode (a scripted plain-FTP server whose `SITE CHMOD` is
//! `502`): the probe that a job sends first finds that out, and no private file is sent after it. Unix only: a local file
//! is private by its mode, which other systems do not have.

use pairpane_core::model::{OpKind, Outcome, RemoteProtocol};
use pretty_assertions::assert_eq;

use super::hostile::site;
use super::jobs::Jobs;
use super::upload_hostile::{ABSENT, count, present};
use crate::test_server::ftp::Script;
use crate::tests::up_rig::set_mode;

const NOT_KEPT_PRIVATE: &str = "Not copied: the server cannot keep this private file private";

#[test]
fn a_private_file_is_refused_before_it_is_sent_once_the_server_has_said_it_takes_no_mode() {
    // The server holds nothing but the probe of the job (an empty file, sent first with a private mode), and answers its
    // `SITE CHMOD` with `502`: that is said once, and the files after it are refused without a `STOR`.
    let empty = present(0, "0644");
    let mut looks = vec![ABSENT, empty.as_str()];

    looks.extend([ABSENT; 40]);

    let (client, server, _fs) = site(
        Script::new()
            .reply_sequence("MLST", &looks)
            .reply("SITE", "502 Not implemented"),
    );
    let fs = client.fs_on(RemoteProtocol::Ftp, server.port());
    let jobs = Jobs::new();
    let names = ["one.txt", "two.txt", "three.txt"];

    for name in names {
        set_mode(&jobs.put_local(name, b"secret"), 0o600);
    }

    let ended = jobs.run(jobs.upload(OpKind::Copy, &fs, "/", &names));

    assert_eq!(ended.outcome, Outcome::Done);
    assert_eq!(ended.errors.len(), 3, "{:?}", ended.errors);
    assert!(ended.errors.iter().all(|item| item.error.message == NOT_KEPT_PRIVATE));
    assert_eq!(
        count(&server, "SITE"),
        1,
        "asked once, by the probe: {:?}",
        server.commands()
    );
    assert_eq!(
        count(&server, "STOR"),
        1,
        "only the probe was sent: {:?}",
        server.commands()
    );
    assert_eq!(server.stored().len(), 1);
}
