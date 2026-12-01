//! Where a folder is for an FTP server (`realpath`: `CWD`, then `PWD`), against `libunftp` and against a server whose `PWD`
//! says odd things, and what a job that needs it does when the server cannot say.

use std::io::ErrorKind;

use pairpane_core::model::{OpKind, RemoteProtocol};
use pretty_assertions::assert_eq;

use super::hostile::site;
use super::jobs::Jobs;
use super::{Ftp, assert_clean};
use crate::test_server::ftp::Script;
use crate::tests::path;

#[test]
fn a_folder_is_where_the_server_says_it_is() {
    for hidden in [&[][..], &["MLST"]] {
        let ftp = Ftp::offered();

        ftp.pool.hide_ftp_features(hidden);
        ftp.server.put("data/sub dir/a.txt", b"x");
        ftp.server.put("data/deep/er/b.txt", b"x");

        let fs = ftp.fs(RemoteProtocol::Ftps);

        for (asked, expected) in [
            ("/", "/"),
            ("/data", "/data"),
            ("/data/sub dir", "/data/sub dir"),
            ("/data/deep/er", "/data/deep/er"),
        ] {
            assert_eq!(
                fs.realpath(&path(asked)).expect("a folder").to_string(),
                expected,
                "{asked} {hidden:?}"
            );
        }
    }
}

#[test]
fn a_folder_that_is_not_there_is_not_found_and_the_site_goes_on() {
    for hidden in [&[][..], &["MLST"]] {
        let ftp = Ftp::offered();

        ftp.pool.hide_ftp_features(hidden);
        ftp.server.put("data/a.txt", b"x");

        let fs = ftp.fs(RemoteProtocol::Ftps);

        for missing in ["/nowhere", "/data/nowhere", "/data/a.txt/inside"] {
            let error = fs.realpath(&path(missing)).expect_err("not there");

            assert_eq!(error.kind(), ErrorKind::NotFound, "{missing} {hidden:?}");
            ftp.assert_clean(&error);
        }

        // A file is no folder: there is no path of it to say.
        let error = fs.realpath(&path("/data/a.txt")).expect_err("a file");

        assert!(
            matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory),
            "{error:?}"
        );
        assert_eq!(fs.realpath(&path("/data")).expect("a folder").to_string(), "/data");
    }
}

#[test]
fn a_pwd_that_names_no_absolute_folder_is_unsupported_and_one_that_does_is_taken_as_it_is() {
    for (reply, expected) in [
        ("257 \"relative/dir\" is the folder", None),
        ("257 /no/quotes is the folder", None),
        ("257 \"/unclosed is the folder", None),
        ("257 \"\" nothing", None),
        ("257 \"/a/../b\" up and down", None),
        ("257 \"/with space/\" ok", Some("/with space")),
        ("257 \"/say \"\"hi\"\"\" quoted", Some("/say \"hi\"")),
        ("257 \"//\" twice", Some("/")),
    ] {
        let (_client, server, fs) = site(Script::new().reply("PWD", reply).sentinel("SENTINEL-4f9c1e"));

        match (fs.realpath(&path("/some")), expected) {
            (Ok(folder), Some(expected)) => assert_eq!(folder.to_string(), expected, "{reply}"),
            (Err(error), None) => {
                assert_eq!(error.kind(), ErrorKind::Unsupported, "{reply}");
                assert_clean(&error, server.port(), &["relative/dir", "no/quotes", "unclosed"]);
            }
            (other, expected) => panic!("{reply}: {other:?} for {expected:?}"),
        }
    }
}

#[test]
fn a_cwd_the_server_refuses_is_not_found() {
    let (_client, server, fs) = site(
        Script::new()
            .reply("CWD", "550 No such folder")
            .sentinel("SENTINEL-4f9c1e"),
    );
    let error = fs.realpath(&path("/some")).expect_err("not there");

    assert_eq!(error.kind(), ErrorKind::NotFound);
    assert_clean(&error, server.port(), &[]);
}

#[test]
fn a_cwd_refused_with_a_code_of_its_own_is_told_by_a_look_at_the_path() {
    let file = "250-Listing\r\n type=file;size=1;modify=20240102030405; a.txt\r\n250 End";
    let folder = "250-Listing\r\n type=dir;modify=20240102030405; a\r\n250 End";

    // Nothing there: not found. A file: not a folder. A folder that is refused stays a refusal.
    for (look, expected) in [
        ("550 No such file or folder", ErrorKind::NotFound),
        (file, ErrorKind::NotADirectory),
        (folder, ErrorKind::Other),
    ] {
        let (_client, server, fs) = site(
            Script::new()
                .reply("CWD", "501 Cannot go there")
                .reply("MLST", look)
                .sentinel("SENTINEL-4f9c1e"),
        );
        let error = fs.realpath(&path("/a.txt/inside")).expect_err("refused");

        assert_eq!(error.kind(), expected, "{look}");
        assert_clean(&error, server.port(), &["inside"]);
    }
}

#[test]
fn a_path_inside_a_file_is_not_found_where_the_server_refuses_cwd_and_has_no_mlst() {
    // Without MLST the look lists the parent, which is a file the server will not enter either: not there.
    let (_client, server, fs) = site(
        Script::new()
            .features(&["EPSV", "SIZE", "MDTM"])
            .reply("CWD", "501 Cannot go there")
            .sentinel("SENTINEL-7d2a90"),
    );
    let error = fs.realpath(&path("/a.txt/inside")).expect_err("refused");

    assert_eq!(error.kind(), ErrorKind::NotFound);
    assert_clean(&error, server.port(), &["inside"]);
}

#[test]
fn a_job_that_needs_the_path_of_a_folder_is_refused_before_it_writes_anything_when_the_server_cannot_say() {
    let (_client, server, fs) = site(Script::new().reply("PWD", "257 \"relative\" nope"));
    let jobs = Jobs::new();

    jobs.put_local("a.txt", b"alpha");

    let ended = jobs.run(jobs.upload(OpKind::Copy, &fs, "/some", &["a.txt"]));

    assert_eq!(
        ended.failure(),
        "this server cannot tell where a folder is, so files cannot be copied to it"
    );

    let commands = server.commands();

    assert!(
        !commands.iter().any(|command| ["STOR", "MKD", "DELE", "RNFR"]
            .iter()
            .any(|verb| command.starts_with(verb))),
        "{commands:?}"
    );
}

#[test]
fn a_server_that_does_not_resolve_links_is_refused_through_a_link() {
    // `PWD` says the folder is where it was asked for, and the listing says that it is a link.
    let (_client, server, fs) = site(
        Script::new()
            .features(&["EPSV", "SIZE", "MDTM"])
            .reply("PWD", "257 \"/ln\" the folder")
            .listing("lrwxrwxrwx 1 u g 5 Jan 01 2024 ln -> /else\r\n"),
    );
    let jobs = Jobs::new();

    jobs.put_local("a.txt", b"alpha");

    let ended = jobs.run(jobs.upload(OpKind::Copy, &fs, "/ln", &["a.txt"]));

    assert_eq!(
        ended.failure(),
        "this server does not say where a linked folder really is, so files cannot be copied into it through a link"
    );
    assert!(!server.commands().iter().any(|command| command.starts_with("STOR")));
}
