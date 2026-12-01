//! What the writer of an FTP file and the folder calls do with `SITE CHMOD` and with a server that closes the data of an
//! upload (a scripted plain-FTP server): `500`, `502` and `504` say that the command is not there, `SITE CHMOD` is given the
//! name alone as `./name` (after a `CWD` of the folder above it, which `PWD` confirms), a name that `SITE` may misread is
//! never sent to it, and a server that runs out of room in the middle of a file says so.

use std::io::ErrorKind;
use std::sync::Arc;

use pairpane_core::vfs::{RemoteFs, RemoteWriter};
use pretty_assertions::assert_eq;

use super::hostile::site;
use super::upload_hostile::{ABSENT, FILE, chmod_in, count, end, never, present, wait_for_removal};
use super::{Client, SENTINEL, assert_clean};
use crate::test_server::ftp::{Script, ScriptServer};
use crate::tests::path;

/// A server that takes `files` uploads of five bytes: each name is absent before its file is stored, and a file of five bytes
/// with the mode `0644` after.
fn taking_files(files: usize) -> Script {
    let there = present(5, "0644");
    let replies: Vec<&str> = (0..files).flat_map(|_| [ABSENT, there.as_str()]).collect();

    Script::new().reply_sequence("MLST", &replies).sentinel(SENTINEL)
}

/// Writes five bytes to the new file `name` and finishes it with `mode`: whether the mode was set (the file is whole).
fn finished_with(fs: &dyn RemoteFs, name: &str, mode: u32) -> std::io::Result<()> {
    let mut writer = fs.create_new(&path(name), 0o600).expect("created");

    writer.write(b"hello", &never()).expect("written");

    let finished = writer.finish(&end(mode, None), &never());

    assert_eq!(finished.meta.expect("whole").size, 5, "{name}");

    finished.meta_set
}

#[test]
fn a_site_chmod_the_server_does_not_know_is_not_asked_again() {
    // The name that reaches `SITE` is one that cannot be misread, so a `500` is the server's "no such command" as `502` and
    // `504` are: the first answer is the last time it is asked.
    for reply in ["500 Syntax error", "502 Not implemented", "504 Not implemented here"] {
        let (_client, server, fs) = site(taking_files(3).reply("SITE", reply));

        for round in 0..3 {
            let error = finished_with(&*fs, &format!("/f{round}.bin"), 0o640).expect_err("not set");

            assert_eq!(error.kind(), ErrorKind::Unsupported, "{reply} round {round}");
        }

        assert_eq!(count(&server, "SITE"), 1, "{reply}: {:?}", server.commands());
        assert_eq!(count(&server, "DELE"), 0, "{reply}: the files stay");
    }
}

#[test]
fn a_name_site_may_read_as_more_than_a_name_is_never_given_to_it() {
    let (_client, server, fs) = site(taking_files(20));

    for name in [
        "/a*b",
        "/what?",
        "/a[1]",
        "/x{y,z}",
        "/two  spaces",
        "/ lead",
        "/trail ",
        "/b\tc",
        "/b\u{b}c",
        "/b\u{c}c",
        "/x \"y z\"",
        "/back\\slash",
        "/dir/ in ",
        "/-opt",
        "/~",
        "/~root",
        "/d/~",
    ] {
        let error = finished_with(&*fs, name, 0o640).expect_err(name);

        assert_eq!(error.kind(), ErrorKind::Unsupported, "{name:?}");
    }

    assert_eq!(count(&server, "SITE"), 0, "{:?}", server.commands());

    // A plain name with a single space is given to it, with the folder entered first.
    finished_with(&*fs, "/one space.bin", 0o640).expect("set");

    assert_eq!(count(&server, "SITE"), 1);
    assert!(chmod_in(&server, "/", "640 one space.bin"), "{:?}", server.commands());

    // The same for a folder: it is made, and its mode is not given.
    fs.make_dir(&path("/d*r"), 0o750).expect("made");
    fs.make_dir(&path("/d\ter"), 0o750).expect("made");
    for folder in ["/d[r]", "/d\ter"] {
        assert_eq!(
            fs.set_folder_meta(&path(folder), 0o750, None)
                .expect_err("not given")
                .kind(),
            ErrorKind::Unsupported,
            "{folder:?}"
        );
    }
    assert_eq!(count(&server, "SITE"), 1, "{:?}", server.commands());
    assert_eq!(count(&server, "MKD"), 2);
}

#[test]
fn a_file_below_a_folder_with_odd_characters_in_its_name_is_given_its_mode_by_its_own_name() {
    let (_client, server, fs) = site(taking_files(3));

    for (folder, name) in [
        ("/Photos [2020]", "a.txt"),
        ("/two  spaces", "b.txt"),
        ("/ lead/tab\there", "c.txt"),
    ] {
        finished_with(&*fs, &format!("{folder}/{name}"), 0o640).expect("set");

        assert!(
            chmod_in(&server, folder, &format!("640 {name}")),
            "{folder}: {:?}",
            server.commands()
        );
    }

    assert_eq!(count(&server, "SITE"), 3);

    // A folder made below one is given its mode the same way.
    fs.make_dir(&path("/Photos [2020]/new"), 0o750).expect("made");

    assert!(
        chmod_in(&server, "/Photos [2020]", "750 new"),
        "{:?}",
        server.commands()
    );
}

#[test]
fn a_mode_is_not_given_when_the_server_is_not_in_the_folder_that_was_entered() {
    // A server that trims the end of the path of `CWD` is in `/x/b` after `CWD /x/b `: the name would be a file there.
    let (_client, server, fs) = site(taking_files(1).reply("PWD", "257 \"/x/b\" is the current folder"));

    let error = finished_with(&*fs, "/x/b /f.bin", 0o640).expect_err("not given");

    assert_eq!(error.kind(), ErrorKind::Unsupported);
    assert!(
        server.commands().contains(&"CWD /x/b ".to_owned()),
        "{:?}",
        server.commands()
    );
    assert_eq!(count(&server, "SITE"), 0, "{:?}", server.commands());
    assert_eq!(count(&server, "DELE"), 0, "the file stays");

    // A server that says where it is, as it was asked, is given the mode.
    let (_client, server, fs) = site(taking_files(1));

    finished_with(&*fs, "/x/b /f.bin", 0o640).expect("set");

    assert!(chmod_in(&server, "/x/b ", "640 f.bin"), "{:?}", server.commands());
}

/// A site on a server that takes `taken` bytes of an upload, says `reply` (nothing when it is empty) and closes the data
/// connection.
fn running_out(taken: u64, reply: &str) -> (Client, ScriptServer, Arc<dyn RemoteFs>) {
    site(
        Script::new()
            .reply("MLST", ABSENT)
            .stor_cut_after(taken, reply)
            .sentinel(SENTINEL),
    )
}

/// Writes 64 KiB blocks to `FILE` until a write fails: the writer and the error.
fn write_until_it_fails(fs: &dyn RemoteFs) -> (Box<dyn RemoteWriter>, std::io::Error) {
    let mut writer = fs.create_new(&path(FILE), 0o600).expect("created");
    let block = vec![7_u8; 64 * 1024];

    for _ in 0..4096 {
        if let Err(error) = writer.write(&block, &never()) {
            return (writer, error);
        }
    }

    panic!("every write was taken");
}

#[test]
fn a_server_that_runs_out_of_room_in_the_middle_of_a_file_says_so_and_not_that_the_connection_was_lost() {
    for (reply, kind, text) in [
        (
            "552 Over the limit SECRET-WORD",
            ErrorKind::StorageFull,
            "the server's storage limit is used up",
        ),
        (
            "452 Disk full SECRET-WORD",
            ErrorKind::StorageFull,
            "the server has no room for it",
        ),
        ("550 Not allowed SECRET-WORD", ErrorKind::Other, "the server refused it"),
    ] {
        let (_client, server, fs) = running_out(1 << 17, reply);
        let (mut writer, error) = write_until_it_fails(&*fs);

        assert_eq!((error.kind(), error.to_string().as_str()), (kind, text), "{reply}");
        assert_clean(&error, server.port(), &["SECRET-WORD", FILE]);

        // The writer has failed for good, with the same words, and the file is removed.
        let later = writer.write(b"more", &never()).expect_err("failed");

        assert_eq!(later.to_string(), text, "{reply}");
        drop(writer);
        wait_for_removal(&server);
    }
}

#[test]
fn a_server_that_closes_the_data_with_no_word_is_a_lost_connection() {
    let (_client, _server, fs) = running_out(1 << 17, "");
    let (_writer, error) = write_until_it_fails(&*fs);

    assert_eq!(
        (error.kind(), error.to_string().as_str()),
        (ErrorKind::ConnectionAborted, "the connection to the server was lost")
    );
}
