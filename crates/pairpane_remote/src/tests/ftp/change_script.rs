//! What the calls that change names do when the server answers oddly (a scripted plain-FTP server): a target that is there is
//! `AlreadyExists` and `RNFR` is never sent for it, a refusal says by a look at the names whether the item was gone, the name
//! was taken or the server just refused, and `SITE CHMOD` is not asked again of a server that does not know it. Nothing the
//! server says is repeated in an error.

use std::io::ErrorKind;
use std::time::{Duration, Instant};

use pretty_assertions::assert_eq;

use super::hostile::site;
use super::upload_hostile::present;
use super::{SENTINEL, assert_clean};
use crate::test_server::ftp::{Script, ScriptServer};
use crate::tests::down_rig::wait_until;
use crate::tests::path;

const ABSENT: &str = "550 No such file or folder";
const REFUSED: &str = "the server refused it";
const TAKEN: &str = "something with this name is already there";

/// What `MLST` says of a folder that is there.
fn folder() -> String {
    "250-Listing\r\n type=dir;modify=20240102030405;UNIX.mode=0755; d\r\n250 End".to_owned()
}

/// How many commands that begin with `verb` the server got.
fn count(server: &ScriptServer, verb: &str) -> usize {
    server
        .commands()
        .iter()
        .filter(|command| command.starts_with(verb))
        .count()
}

/// Whether a command was sent that begins with one of the verbs that change a name.
fn changed(server: &ScriptServer) -> bool {
    ["RNFR", "RNTO", "MKD", "DELE", "RMD", "STOR"]
        .iter()
        .any(|verb| count(server, verb) > 0)
}

#[test]
fn a_rename_onto_a_name_the_server_has_is_already_exists_and_nothing_is_sent() {
    // With `MLST` (which says it is there for every name), and without (`SIZE` says so).
    for (way, script) in [
        ("MLST", Script::new().sentinel(SENTINEL)),
        // No sentinel: the library reads a size at the end of the line.
        ("SIZE", Script::new().features(&["EPSV", "SIZE", "MDTM"])),
    ] {
        let (_client, server, fs) = site(script);
        let error = fs.rename(&path("/a"), &path("/b")).expect_err("taken");

        assert_eq!(error.kind(), ErrorKind::AlreadyExists, "{way}");
        assert_clean(&error, server.port(), &["/a", "/b"]);
        assert!(!changed(&server), "{way}: {:?}", server.commands());
    }
}

#[test]
fn a_server_that_does_not_answer_the_look_for_a_name_is_no_answer_that_it_is_free() {
    // Without `MLST` a name is looked for with `SIZE`, then `CWD`: only a `550` of each says it is not there. A server that does
    // not do `SIZE` (or does not do `CWD` of a name that is not a folder) leaves it open, and nothing is replaced or overwritten.
    let no_mlst = || Script::new().features(&["EPSV", "SIZE", "MDTM"]);

    for (what, script) in [
        ("SIZE 502", no_mlst().reply("SIZE", "502 Not implemented")),
        ("SIZE 500", no_mlst().reply("SIZE", "500 Syntax error")),
        ("SIZE 504", no_mlst().reply("SIZE", "504 Not implemented here")),
        (
            "CWD 502",
            no_mlst()
                .reply("SIZE", ABSENT)
                .reply_sequence("CWD", &["250 Done", "502 Not implemented"]),
        ),
    ] {
        let (_client, server, fs) = site(script);
        let renamed = fs.rename(&path("/a"), &path("/b")).expect_err(what);

        assert_eq!(renamed.kind(), ErrorKind::Unsupported, "{what}");
        assert_clean(&renamed, server.port(), &["/a", "/b"]);
        assert!(!changed(&server), "{what}: {:?}", server.commands());

        let made = fs.create_new(&path("/c"), 0o600).map(|_| ()).expect_err(what);

        assert_eq!(made.kind(), ErrorKind::Unsupported, "{what}");
        assert!(!changed(&server), "{what}: {:?}", server.commands());
    }
}

#[test]
fn a_rename_is_one_rnfr_and_one_rnto_after_a_look_and_a_name_put_there_meanwhile_is_replaced() {
    // The residual of a protocol with no rename that refuses to replace: what is put at the new name between the look and
    // `RNTO` is replaced, and the call says it is done.
    let (_client, server, fs) = site(Script::new().reply("MLST", ABSENT));

    fs.rename(&path("/a"), &path("/b")).expect("renamed");

    let commands = server.commands();
    let place = |command: &str| commands.iter().position(|sent| sent == command).expect(command);

    assert!(place("MLST /b") < place("RNFR /a"), "{commands:?}");
    assert_eq!(place("RNFR /a") + 1, place("RNTO /b"), "{commands:?}");
    assert_eq!(count(&server, "RNFR") + count(&server, "RNTO"), 2);
}

#[test]
fn a_refused_rename_is_told_by_a_look_at_both_names() {
    // `MLST` is asked for the target first (it must not be there), then, once the server refuses, for the source and the
    // target again.
    for (what, refused, looks, kind, text) in [
        (
            "the source is gone",
            "RNFR",
            [ABSENT, ABSENT, ABSENT],
            ErrorKind::NotFound,
            "no such file or folder",
        ),
        (
            "the source is there",
            "RNFR",
            [ABSENT, "there", ABSENT],
            ErrorKind::Other,
            REFUSED,
        ),
        (
            "the target appeared",
            "RNTO",
            [ABSENT, "there", "there"],
            ErrorKind::AlreadyExists,
            TAKEN,
        ),
        (
            "the refusal stands",
            "RNTO",
            [ABSENT, "there", ABSENT],
            ErrorKind::Other,
            REFUSED,
        ),
        (
            "the look failed",
            "RNTO",
            [ABSENT, "421 Closing", "421 Closing"],
            ErrorKind::Other,
            REFUSED,
        ),
    ] {
        let there = present(5, "0644");
        let replies: Vec<&str> = looks
            .iter()
            .map(|look| if *look == "there" { there.as_str() } else { *look })
            .collect();
        let (_client, server, fs) = site(
            Script::new()
                .reply_sequence("MLST", &replies)
                .reply(refused, "550 Refused SECRET-WORD")
                .sentinel(SENTINEL),
        );
        let error = fs.rename(&path("/a"), &path("/b")).expect_err("refused");

        // A look that fails leaves the refusal as it was.
        assert_eq!((error.kind(), error.to_string().as_str()), (kind, text), "{what}");

        assert_clean(&error, server.port(), &["SECRET-WORD", "/a", "/b"]);
    }
}

#[test]
fn a_refused_new_folder_is_already_exists_only_when_a_look_finds_the_name() {
    for (what, look, kind, text) in [
        ("it is there", folder(), ErrorKind::AlreadyExists, TAKEN),
        ("it is not", ABSENT.to_owned(), ErrorKind::Other, REFUSED),
    ] {
        let (_client, server, fs) = site(
            Script::new()
                .reply("MKD", "550 Exists SECRET-WORD")
                .reply("MLST", &look)
                .sentinel(SENTINEL),
        );
        let error = fs.make_dir(&path("/d"), 0o755).expect_err("refused");

        assert_eq!((error.kind(), error.to_string().as_str()), (kind, text), "{what}");
        assert_clean(&error, server.port(), &["SECRET-WORD", "/d"]);
        assert_eq!(
            count(&server, "SITE"),
            0,
            "{what}: no mode is given to a folder that was not made"
        );
    }
}

#[test]
fn a_folder_that_is_made_is_given_its_mode_and_a_server_that_does_not_know_site_chmod_is_not_asked_again() {
    let (_client, server, fs) = site(Script::new().reply("SITE", "502 Not implemented"));

    fs.make_dir(&path("/d"), 0o750).expect("made");
    fs.make_dir(&path("/e"), 0o750).expect("made");

    let commands = server.commands();

    assert!(commands.contains(&"MKD /d".to_owned()), "{commands:?}");
    assert!(commands.contains(&"SITE CHMOD 750 /d".to_owned()), "{commands:?}");
    assert_eq!(count(&server, "SITE"), 1, "{commands:?}");
    assert_eq!(count(&server, "MKD"), 2);

    // A server that knows it gets it for every folder.
    let (_client, server, fs) = site(Script::new());

    fs.make_dir(&path("/d"), 0o750).expect("made");
    fs.make_dir(&path("/e"), 0o700).expect("made");

    assert_eq!(count(&server, "SITE"), 2);
}

#[test]
fn a_refused_removal_is_not_found_only_when_a_look_says_the_name_is_gone() {
    // With `MLST`, and with `SIZE` and `CWD` (a server whose name is there for them, or not).
    // The scripts that look with `SIZE` have no sentinel on their replies: the library reads a size at the end of the line.
    let by_size = |only: &[&str]| Script::new().features(&["EPSV", "SIZE", "MDTM"]).only_names(only);
    let by_mlst = || Script::new().sentinel(SENTINEL);

    for (what, script, kind, text) in [
        (
            "MLST says it is gone",
            by_mlst().reply("MLST", ABSENT),
            ErrorKind::NotFound,
            "no such file or folder",
        ),
        (
            "MLST says it is there",
            by_mlst().reply("MLST", &present(5, "0644")),
            ErrorKind::Other,
            REFUSED,
        ),
        (
            "SIZE and CWD say it is gone",
            by_size(&[]),
            ErrorKind::NotFound,
            "no such file or folder",
        ),
        ("SIZE says it is there", by_size(&["x"]), ErrorKind::Other, REFUSED),
    ] {
        for verb in ["DELE", "RMD"] {
            let (_client, server, fs) = site(script.clone().reply(verb, "550 Not allowed SECRET-WORD"));
            let error = if verb == "DELE" {
                fs.remove_file(&path("/x"))
            } else {
                fs.remove_dir(&path("/x"))
            }
            .expect_err("refused");

            assert_eq!(
                (error.kind(), error.to_string().as_str()),
                (kind, text),
                "{what} {verb}"
            );
            assert_clean(&error, server.port(), &["SECRET-WORD", "/x"]);
        }
    }
}

#[test]
fn a_file_that_is_discarded_is_removed_again_once_when_the_server_refused_the_first_time() {
    let (_client, server, fs) = site(Script::new().reply("DELE", "550 Busy"));
    let started = Instant::now();

    fs.discard_file(&path("/f.bin")).expect("accepted");

    // The call does not wait for the removal, which is tried again after a pause and then given up.
    assert!(
        started.elapsed() < Duration::from_millis(250),
        "{:?}",
        started.elapsed()
    );
    wait_until("the second try", || count(&server, "DELE") >= 2);
    assert!(
        started.elapsed() >= Duration::from_millis(250),
        "{:?}",
        started.elapsed()
    );

    // No third.
    assert_eq!(fs.lstat(&path("/")).expect("looked").map(|meta| meta.size), Some(0));
    assert_eq!(count(&server, "DELE"), 2);
}
