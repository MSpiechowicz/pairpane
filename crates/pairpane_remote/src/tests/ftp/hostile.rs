//! A server that is odd, faulty or hostile, scripted: what it says is never trusted, never repeated in an error, and never
//! makes the client wait for it without end or hold what it sends without limit.

use std::io::ErrorKind;
use std::sync::Arc;
use std::time::{Duration, Instant};

use pairpane_core::model::{OpKind, Outcome, RemoteProtocol};
use pairpane_core::ops::fetch_server_file;
use pairpane_core::vfs::{RemoteFs, RemoteKind};
use pretty_assertions::assert_eq;

use super::jobs::Jobs;
use super::{Client, SENTINEL, assert_clean, kinds, list, list_error, names, read_file};
use crate::ftp::Limits;
use crate::test_server::ftp::{Payload, Script, ScriptServer};
use crate::tests::path;

/// A site on a scripted server (plain FTP, the password is the one it takes).
pub(super) fn site(script: Script) -> (Client, ScriptServer, Arc<dyn RemoteFs>) {
    let client = Client::new();
    let server = script.start();
    let fs = client.fs_on(RemoteProtocol::Ftp, server.port());

    (client, server, fs)
}

/// What a client should never say: where the server is, what it said, what a path of it was.
const NEVER: [&str; 3] = ["/secret", "10.0.0.1", "SECRET-WORD"];

fn clean(error: &std::io::Error, server: &ScriptServer) {
    assert_clean(error, server.port(), &NEVER);
}

#[test]
fn a_server_with_nothing_but_list_and_pasv_is_listed() {
    let (_client, server, fs) = site(Script::new().features(&[]).listing(
        "total 3\r\ndrwxr-xr-x 1 u g 0 Jan 01 2024 docs\r\n-rw-r--r-- 1 u g 5 Jan 01 2024 a.txt\r\n\
                 lrwxrwxrwx 1 u g 5 Jan 01 2024 ln -> a.txt\r\n",
    ));
    let entries = list(&*fs, "/");

    assert_eq!(
        kinds(&entries),
        [
            ("a.txt", RemoteKind::File),
            ("docs", RemoteKind::Dir),
            ("ln", RemoteKind::Link)
        ]
    );

    let commands = server.commands();

    assert!(
        commands.contains(&"LIST".to_owned()) && commands.contains(&"PASV".to_owned()),
        "{commands:?}"
    );
    assert!(
        !commands
            .iter()
            .any(|command| command.starts_with("MLS") || command == "EPSV"),
        "{commands:?}"
    );
}

#[test]
fn an_address_in_the_pasv_answer_is_not_connected_to() {
    // The server names `10.0.0.1`, which no test machine answers: a client that went there would wait for its limit.
    let started = Instant::now();
    let (_client, server, fs) = site(
        Script::new()
            .features(&[])
            .pasv_address([10, 0, 0, 1])
            .listing("-rw-r--r-- 1 u g 5 Jan 01 2024 a.txt\r\n"),
    );

    assert_eq!(names(&*fs, "/"), ["a.txt"]);
    assert_eq!(server.data_connections(), 1);
    assert!(started.elapsed() < Duration::from_secs(4), "{:?}", started.elapsed());
}

#[test]
fn epsv_that_is_listed_but_refused_falls_back_to_pasv() {
    let (_client, server, fs) = site(
        Script::new()
            .reply("EPSV", "500 what is that")
            .mlsd("type=file;size=1;modify=20240101000000; a.txt\r\n"),
    );

    assert_eq!(names(&*fs, "/"), ["a.txt"]);

    let commands = server.commands();
    let first = |name: &str| commands.iter().position(|command| command == name).expect(name);

    assert!(first("EPSV") < first("PASV"), "{commands:?}");
}

#[test]
fn an_mlsd_listing_with_odd_lines_gives_the_good_ones() {
    let listing = [
        "type=cdir;modify=20240101000000; .",
        "type=pdir;modify=20240101000000; ..",
        "type=file;size=5;modify=20240101000000;UNIX.mode=0644; ok.txt",
        "type=file;size=abc;modify=99999999999999; odd facts.txt",
        "type=OS.unix=slink:/elsewhere;size=3; linked",
        "type=dir;modify=20240101000000; folder",
        "garbage",
        "type=file;size=1; with/slash",
        "type=file;size=1; ",
    ]
    .join("\r\n");
    let (_client, _server, fs) = site(Script::new().mlsd(listing.as_str()));
    let entries = list(&*fs, "/");

    assert_eq!(
        kinds(&entries),
        [
            ("folder", RemoteKind::Dir),
            ("linked", RemoteKind::Link),
            ("odd facts.txt", RemoteKind::File),
            ("ok.txt", RemoteKind::File)
        ]
    );
    assert_eq!(entries[2].meta.modified_ms, None, "a time that is no time is no time");
    assert_eq!(entries[3].meta.modified_ms, Some(1_704_067_200_000));
}

#[test]
fn a_list_listing_with_bad_lines_gives_the_good_ones() {
    let mut listing: Vec<u8> = b"total 12\r\n-rw-r--r-- 1 u g 5 Jan 01 2024 good1.txt\r\n".to_vec();

    listing.extend(b"-rw-r--r-- 1 u g 5 Jan 01 2024 sl/ash.txt\r\n");
    listing.extend(b"-rw-r--r-- 1 u g 5 Jan 01 2024 bad\xff\xfename.txt\r\n");
    listing.extend(format!("-rw-r--r-- 1 u g 5 Jan 01 2024 {}\r\n", "a".repeat(20_000)).as_bytes());
    listing.extend(b"this is not a listing line at all\r\n\x00\x01\x02\r\n");
    listing.extend(b"drwxr-xr-x 2 u g 0 Jan 01 2024 .\r\ndrwxr-xr-x 2 u g 0 Jan 01 2024 ..\r\n");
    listing.extend(b"-rw-r--r-- 1 u g 5 Jan 01 2024 good2.txt");

    let (_client, _server, fs) = site(Script::new().features(&[]).listing(listing));

    assert_eq!(names(&*fs, "/"), ["good1.txt", "good2.txt"]);
}

#[test]
fn a_listing_that_is_too_large_is_refused_within_its_limit_and_the_site_goes_on() {
    let limits = Limits {
        line: 8 * 1024,
        listing: 1024 * 1024,
        entries: usize::MAX,
        name_bytes: usize::MAX,
        ..Limits::STANDARD
    };
    let endless = [
        // Lines without end.
        Payload::Repeat {
            line: b"-rw-r--r-- 1 u g 5 Jan 01 2024 f\r\n".to_vec(),
            times: u64::MAX,
        },
        // One line without end.
        Payload::Repeat {
            line: vec![b'a'; 1024],
            times: u64::MAX,
        },
        // Many more bytes than the limit, which ends.
        Payload::Repeat {
            line: b"-rw-r--r-- 1 u g 5 Jan 01 2024 f\r\n".to_vec(),
            times: 100_000,
        },
    ];

    for payload in endless {
        let client = Client::new();

        client.pool.limit_ftp_listing(limits);

        let server = Script::new().features(&[]).listing(payload.clone()).start();
        let fs = client.fs_on(RemoteProtocol::Ftp, server.port());
        let started = Instant::now();
        let error = list_error(&*fs, "/");

        assert_eq!(error.kind(), ErrorKind::Other);
        assert_eq!(error.to_string(), "the folder is too large to list", "{payload:?}");
        assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
        clean(&error, &server);

        // The connection that was in the middle of the listing is gone; the site opens another for what comes next.
        let again = list_error(&*fs, "/");

        assert_eq!(again.to_string(), error.to_string());
        assert!(server.connections() >= 2, "{}", server.connections());
    }
}

#[test]
fn a_listing_with_too_many_entries_is_refused() {
    let client = Client::new();

    client.pool.limit_ftp_listing(Limits {
        entries: 100,
        ..Limits::STANDARD
    });

    let server = Script::new()
        .features(&[])
        .listing(Payload::Repeat {
            line: b"-rw-r--r-- 1 u g 5 Jan 01 2024 f\r\n".to_vec(),
            times: 1_000_000,
        })
        .start();
    let fs = client.fs_on(RemoteProtocol::Ftp, server.port());
    let error = list_error(&*fs, "/");

    assert_eq!(error.kind(), ErrorKind::Other);
    assert_eq!(error.to_string(), "the folder has too many entries");
}

#[test]
fn a_421_in_the_middle_of_a_session_is_a_lost_connection() {
    let (_client, server, fs) = site(Script::new().hang_up_on("CWD", "421 closing, bye /secret"));
    let error = list_error(&*fs, "/folder");

    assert_eq!(error.kind(), ErrorKind::ConnectionAborted);
    assert_eq!(error.to_string(), "the connection to the server was lost");
    clean(&error, &server);

    // Once on the old connection, once more on a new one, and then it stops.
    let tries = server
        .commands()
        .iter()
        .filter(|command| command.starts_with("CWD"))
        .count();

    assert_eq!(tries, 2);
    assert_eq!(server.connections(), 2);
}

#[test]
fn a_folder_the_server_refuses_with_a_code_of_its_own_is_a_refusal_and_a_file_is_not_a_folder() {
    // `CWD` on a file is answered with whatever code a server has for it (here `451`); the look at the path tells which.
    let (_client, server, fs) = site(Script::new().reply("CWD", "451 not for you /secret"));
    let error = list_error(&*fs, "/a.txt");

    assert_eq!(
        (error.kind(), error.to_string().as_str()),
        (ErrorKind::NotADirectory, "this is not a folder")
    );
    clean(&error, &server);

    let folder = "250-Listing\r\n type=dir;modify=20240102030405;UNIX.mode=0755; folder\r\n250 End";
    let (_client, server, fs) = site(
        Script::new()
            .reply("CWD", "451 not for you /secret")
            .reply("MLST", folder),
    );
    let error = list_error(&*fs, "/folder");

    assert_eq!(
        (error.kind(), error.to_string().as_str()),
        (ErrorKind::Other, "the server refused it")
    );
    clean(&error, &server);
}

#[test]
fn a_server_with_no_room_at_the_greeting_is_a_fixed_refusal() {
    let client = Client::new();
    let server = Script::new().greeting("421 too many users SECRET-WORD").start();
    let error = client
        .connect_to(RemoteProtocol::Ftp, server.port(), None)
        .expect_err("refused");

    assert_eq!(error.kind(), ErrorKind::QuotaExceeded);
    assert_eq!(error.to_string(), "the server has too many connections");
    clean(&error, &server);
}

/// The script of a file `f.bin` that the server lists with size `listed` and sends as `bytes`, ending with `end`.
fn serving(listed: u64, bytes: usize, end: &str) -> Script {
    Script::new()
        .features(&["EPSV", "SIZE", "MDTM"])
        .listing(format!("-rw-r--r-- 1 u g {listed} Jan 01 2024 f.bin\r\n").as_str())
        .file(vec![b'z'; bytes])
        .transfer_end(end)
}

#[test]
fn a_file_that_is_as_long_as_the_server_said_is_read() {
    let (_client, _server, fs) = site(serving(10, 10, "226 done"));

    assert_eq!(read_file(&*fs, "/f.bin").expect("a file"), vec![b'z'; 10]);
}

#[test]
fn a_file_that_is_not_what_the_server_said_does_not_end_as_a_download() {
    for (listed, bytes, end, case) in [
        (5, 10, "226 done", "more than it said"),
        (10, 5, "226 done", "fewer, then the closing reply"),
        (10, 10, "426 aborted SECRET-WORD /secret", "all, then 426"),
        (10, 10, "550 no /secret", "all, then 550"),
    ] {
        let client = Client::new();
        let server = serving(listed, bytes, end).sentinel(SENTINEL).start();
        let fs = client.fs_on(RemoteProtocol::Ftp, server.port());
        let jobs = Jobs::new();
        let ended = jobs.run(jobs.download(OpKind::Copy, &fs, "/", &["f.bin"]));

        // The item fails (the job goes on), or the server's refusal ends the job; either way it is not a download.
        let message = match &ended.outcome {
            Outcome::Done => {
                assert_eq!(ended.failed(), ["f.bin"], "{case}: {ended:?}");

                ended.errors[0].error.message.clone()
            }
            Outcome::Failed { error } => error.message.clone(),
            other => panic!("{case}: {other:?}"),
        };

        assert_clean(&std::io::Error::other(message), server.port(), &NEVER);
        assert_eq!(
            jobs.local_tree(),
            Vec::<String>::new(),
            "{case}: no partial file is left"
        );

        // A viewer reading it whole refuses it the same way, and says nothing the server said.
        let error = fetch_server_file(&*fs, &path("/"), "f.bin", 1 << 20, |_| Ok(Vec::new())).expect_err(case);

        clean(&error, &server);
    }
}

#[test]
fn nothing_a_server_says_is_in_an_error() {
    // Each failure the server can answer with, in the replies that are likely to carry a path, a name or a word.
    let replies = [
        ("CWD", "550 /secret: SECRET-WORD no such folder"),
        ("CWD", "530 SECRET-WORD not allowed in /secret"),
        ("CWD", "500 SECRET-WORD"),
        ("CWD", "502 SECRET-WORD"),
        ("CWD", "553 SECRET-WORD /secret"),
        ("CWD", "451 SECRET-WORD /secret"),
        ("MLSD", "425 SECRET-WORD /secret"),
        ("MLSD", "450 SECRET-WORD /secret"),
        ("MLSD", "550 SECRET-WORD /secret"),
        ("MLSD", "999 SECRET-WORD /secret"),
        ("MLSD", "garbage SECRET-WORD /secret"),
    ];

    for (verb, reply) in replies {
        let (_client, server, fs) = site(Script::new().sentinel(SENTINEL).reply(verb, reply));
        let error = list_error(&*fs, "/folder");

        clean(&error, &server);
    }

    let reads = [
        ("RETR", "550 /secret SECRET-WORD"),
        ("RETR", "425 /secret SECRET-WORD"),
        ("RETR", "426 /secret SECRET-WORD"),
        ("MLST", "550 /secret SECRET-WORD"),
        ("MLST", "250- SECRET-WORD\r\n garbage /secret\r\n250 End"),
    ];

    for (verb, reply) in reads {
        let (_client, server, fs) = site(Script::new().sentinel(SENTINEL).file("abc").reply(verb, reply));
        let error = fs.open_read(&path("/f.bin")).map(|_| ()).expect_err("refused");

        clean(&error, &server);
    }
}
