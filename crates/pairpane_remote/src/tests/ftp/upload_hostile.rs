//! What the writer of an FTP file does when the server is odd, faulty or hostile (a scripted plain-FTP server): a `STOR` that
//! is refused, a transfer that ends badly or not at all, a file that is smaller on the server than what was sent, a mode or a
//! time the server does not take, a server that stops reading, and a name that only a look at the name itself finds. Nothing
//! the server says is repeated in an error, and a file that is not whole is removed.

use std::io::ErrorKind;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use pairpane_core::model::RemoteProtocol;
use pairpane_core::vfs::{RemoteFs, RemoteKind, RemoteWriter, WriteEnd};
use pretty_assertions::assert_eq;

use super::hostile::site;
use super::{Client, SENTINEL, assert_clean};
use crate::Timeouts;
use crate::test_server::ftp::{Script, ScriptServer};
use crate::tests::down_rig::wait_until;
use crate::tests::path;
use crate::tests::quick;

/// The path every test writes to.
pub(super) const FILE: &str = "/f.bin";

/// What a server that holds a file of `size` bytes with the mode `mode` answers to `MLST`.
pub(super) fn present(size: u64, mode: &str) -> String {
    format!("250-Listing\r\n type=file;size={size};modify=20240102030405;UNIX.mode={mode}; f.bin\r\n250 End")
}

pub(super) const ABSENT: &str = "550 No such file or folder";

/// A server that takes uploads of five bytes: a name is absent until a file was stored, then it is a file of five bytes with
/// the mode `0644`. (`MLST` is the look at a name; see [`Script::reply_sequence`] for what changes per file.)
pub(super) fn taking() -> Script {
    Script::new()
        .reply("MLST", ABSENT)
        .reply_after_store("MLST", &present(5, "0644"))
        .sentinel(SENTINEL)
}

pub(super) fn end(mode: u32, modified_s: Option<u32>) -> WriteEnd {
    WriteEnd {
        mode,
        modified_s,
        sync: false,
    }
}

pub(super) fn never() -> AtomicBool {
    AtomicBool::new(false)
}

/// A writer of `FILE` that was given five bytes.
pub(super) fn written(fs: &dyn RemoteFs) -> Box<dyn RemoteWriter> {
    let mut writer = fs.create_new(&path(FILE), 0o600).expect("created");

    writer.write(b"hello", &never()).expect("written");

    writer
}

/// How many commands that begin with `verb` the server got.
pub(super) fn count(server: &ScriptServer, verb: &str) -> usize {
    server
        .commands()
        .iter()
        .filter(|command| command.starts_with(verb))
        .count()
}

/// Whether the server was asked `SITE CHMOD` with `rest` (the mode and the name) right after the `CWD` to `dir` and the `PWD`
/// that checks it: the name is given alone, as `./name`, from the folder above it.
pub(super) fn chmod_in(server: &ScriptServer, dir: &str, rest: &str) -> bool {
    let (mode, name) = rest.split_once(' ').expect("a mode and a name");
    let (cwd, site) = (format!("CWD {dir}"), format!("SITE CHMOD {mode} ./{name}"));

    server
        .commands()
        .windows(3)
        .any(|trio| trio[0] == cwd && trio[1] == "PWD" && trio[2] == site)
}

/// Waits for a removal of `FILE` to be asked of the server (the writer that is dropped does it in the background).
pub(super) fn wait_for_removal(server: &ScriptServer) {
    wait_until("the removal of the file", || {
        server.commands().contains(&format!("DELE {FILE}"))
    });
}

#[test]
fn a_stor_the_server_refuses_fails_the_call_in_fixed_words_and_the_connection_goes_on() {
    for (reply, kind, text) in [
        ("550 Not allowed SECRET-WORD", ErrorKind::Other, "the server refused it"),
        (
            "452 Out of room",
            ErrorKind::StorageFull,
            "the server has no room for it",
        ),
        (
            "552 Over the limit",
            ErrorKind::StorageFull,
            "the server's storage limit is used up",
        ),
    ] {
        let (_client, server, fs) = site(taking().stor_reply(reply));
        let error = fs.create_new(&path(FILE), 0o600).map(|_| ()).expect_err("refused");

        assert_eq!((error.kind(), error.to_string().as_str()), (kind, text), "{reply}");
        assert_clean(&error, server.port(), &["SECRET-WORD", FILE]);

        // The server answered, so the connection is in step: the next call is made on it.
        assert_eq!(
            fs.lstat(&path("/")).expect("looked").map(|meta| meta.kind),
            Some(RemoteKind::Dir)
        );
        assert_eq!(server.connections(), 1, "{reply}");
        assert_eq!(count(&server, "DELE"), 0, "nothing was made, so nothing is removed");
    }
}

#[test]
fn a_transfer_that_ends_in_a_failure_fails_the_file_and_the_file_is_removed() {
    for (end_reply, text) in [
        ("426 Connection closed", "the server ended the transfer"),
        ("451 Local error", "the server refused it"),
        ("550 Not allowed", "the server refused it"),
    ] {
        let (_client, server, fs) = site(taking().stor_end(end_reply));
        let mut writer = written(&*fs);
        let finished = writer.finish(&end(0o644, None), &never());
        let error = finished.meta.expect_err("not whole");

        assert_eq!(error.to_string(), text, "{end_reply}");
        assert_clean(&error, server.port(), &[FILE]);

        drop(writer);
        wait_for_removal(&server);
    }
}

#[test]
fn a_server_that_hangs_up_with_no_final_reply_has_not_stored_the_file() {
    let (_client, server, fs) = site(taking().hang_up_after_data());
    let mut writer = written(&*fs);
    let error = writer.finish(&end(0o644, None), &never()).meta.expect_err("no reply");

    assert_eq!(error.kind(), ErrorKind::ConnectionAborted);
    assert_clean(&error, server.port(), &[FILE]);

    drop(writer);
    wait_for_removal(&server);
    // The removal was asked on a connection of its own: the one that lost its reply is not used again.
    assert_eq!(server.connections(), 2);
}

#[test]
fn a_file_that_is_smaller_on_the_server_than_what_was_sent_is_not_whole_and_is_removed() {
    // With `MLST` (a size it says), and with only `SIZE` and `CWD` to look with.
    let by_mlst = Script::new()
        .reply("MLST", ABSENT)
        .reply_after_store("MLST", &present(3, "0644"))
        .sentinel(SENTINEL);
    let by_size = Script::new()
        .features(&["EPSV", "SIZE", "MDTM"])
        .reply("CWD", ABSENT)
        // No sentinel: the library reads the size at the end of the line.
        .reply_sequence("SIZE", &[ABSENT, "213 3"]);

    for (way, script) in [("MLST", by_mlst), ("SIZE", by_size)] {
        let (_client, server, fs) = site(script);
        let mut writer = written(&*fs);
        let error = writer.finish(&end(0o644, None), &never()).meta.expect_err("short");

        assert_eq!(error.kind(), ErrorKind::InvalidData, "{way}");
        assert_eq!(
            error.to_string(),
            "the file on the server is not as large as what was sent",
            "{way}"
        );
        assert_clean(&error, server.port(), &[FILE]);
        assert_eq!(
            count(&server, "SITE"),
            0,
            "{way}: no mode is given to a file that is not whole"
        );

        drop(writer);
        wait_for_removal(&server);
    }
}

#[test]
fn a_size_that_is_larger_than_what_was_sent_is_not_whole_either() {
    let (_client, server, fs) = site(
        Script::new()
            .reply("MLST", ABSENT)
            .reply_after_store("MLST", &present(9, "0644")),
    );
    let mut writer = written(&*fs);

    assert_eq!(
        writer
            .finish(&end(0o644, None), &never())
            .meta
            .expect_err("long")
            .kind(),
        ErrorKind::InvalidData
    );
    drop(writer);
    wait_for_removal(&server);
}

#[test]
fn a_whole_file_with_the_mode_the_server_says_it_has_is_given_no_chmod_and_another_mode_is() {
    let (_client, server, fs) = site(taking());
    let mut writer = written(&*fs);
    let finished = writer.finish(&end(0o644, None), &never());

    assert_eq!(finished.meta.expect("whole").mode, Some(0o644));
    finished.meta_set.expect("nothing was left to set");
    assert_eq!(count(&server, "SITE"), 0, "the mode was the one that was asked");
    drop(writer);

    // A new name: absent before the file is stored, as before.
    let (_client, server, fs) = site(taking());
    let mut writer = written(&*fs);
    let finished = writer.finish(&end(0o600, None), &never());

    finished.meta_set.expect("the mode was set");
    assert_eq!(finished.meta.expect("whole").mode, Some(0o600));
    assert!(chmod_in(&server, "/", "600 f.bin"), "{:?}", server.commands());
    assert_eq!(count(&server, "DELE"), 0, "a whole file stays");
}

#[test]
fn a_server_that_does_not_know_site_chmod_is_not_asked_again() {
    let (_client, server, fs) = site(
        Script::new()
            .reply_sequence("MLST", &[ABSENT, &present(5, "0644"), ABSENT, &present(5, "0644")])
            .reply("SITE", "502 Not implemented"),
    );

    for round in 0..2 {
        let mut writer = fs.create_new(&path(&format!("/f{round}.bin")), 0o600).expect("created");

        writer.write(b"hello", &never()).expect("written");

        let finished = writer.finish(&end(0o600, None), &never());

        // The file is whole, and the mode that was not given is told of.
        assert_eq!(finished.meta.expect("whole").size, 5, "round {round}");
        assert_eq!(
            finished.meta_set.expect_err("not set").kind(),
            ErrorKind::Unsupported,
            "round {round}"
        );
    }

    assert_eq!(count(&server, "SITE"), 1, "{:?}", server.commands());
    assert_eq!(count(&server, "DELE"), 0);
}

#[test]
fn a_time_is_set_with_mfmt_only_when_the_server_lists_it() {
    let listed = taking().with_feature("MFMT");
    let (_client, server, fs) = site(listed);
    let mut writer = written(&*fs);
    let finished = writer.finish(&end(0o644, Some(1_700_000_000)), &never());

    // The mode is the server's already, and the time is given in one command with the time of the day in UTC.
    finished.meta_set.expect("the time was set");
    assert_eq!(finished.meta.expect("whole").modified_ms, Some(1_700_000_000_000));
    assert!(
        server.commands().contains(&format!("MFMT 20231114221320 {FILE}")),
        "{:?}",
        server.commands()
    );
    assert_eq!(count(&server, "SITE"), 0);

    let (_client, server, fs) = site(taking());
    let mut writer = written(&*fs);
    let finished = writer.finish(&end(0o644, Some(1_700_000_000)), &never());

    assert_eq!(finished.meta_set.expect_err("not set").kind(), ErrorKind::Unsupported);
    assert_eq!(count(&server, "MFMT"), 0, "a server that does not list it is not asked");
    assert_eq!(
        count(&server, "MDTM") + count(&server, "SITE"),
        0,
        "the time is never given any other way"
    );
    assert_eq!(finished.meta.expect("whole").size, 5);
}

#[test]
fn a_time_the_server_refuses_to_set_is_told_of_and_the_file_stays() {
    let (_client, server, fs) = site(taking().with_feature("MFMT").reply("MFMT", "550 Not allowed"));
    let mut writer = written(&*fs);
    let finished = writer.finish(&end(0o644, Some(1_700_000_000)), &never());

    assert_eq!(finished.meta.expect("whole").size, 5);
    assert!(finished.meta_set.is_err());
    drop(writer);
    assert_eq!(count(&server, "DELE"), 0);
}

/// A site with a request limit of a second, on a server that reads `bytes` of an upload and then no more.
fn mute_after(bytes: u64) -> (Client, ScriptServer, Arc<dyn RemoteFs>) {
    let client = Client::with(Timeouts {
        request: Duration::from_secs(1),
        ..quick()
    });
    let server = taking().stop_reading_after(bytes).start();
    let fs = client.fs_on(RemoteProtocol::Ftp, server.port());

    (client, server, fs)
}

/// Writes until the call fails (a server that reads nothing takes the writes until its buffers are full).
fn write_until_it_fails(writer: &mut dyn RemoteWriter, cancel: &AtomicBool) -> std::io::Error {
    let block = vec![7_u8; 64 * 1024];

    loop {
        if let Err(error) = writer.write(&block, cancel) {
            return error;
        }
    }
}

#[test]
fn a_server_that_stops_reading_ends_the_write_with_a_timeout_and_the_file_is_removed() {
    let (_client, server, fs) = mute_after(64 * 1024);
    let mut writer = fs.create_new(&path(FILE), 0o600).expect("created");
    let started = Instant::now();
    let error = write_until_it_fails(&mut *writer, &never());

    assert_eq!(error.kind(), ErrorKind::TimedOut);
    assert_clean(&error, server.port(), &[FILE]);
    assert!(started.elapsed() >= Duration::from_secs(1), "{:?}", started.elapsed());
    assert!(started.elapsed() < Duration::from_secs(20), "{:?}", started.elapsed());

    // The first failure is what every later call says, and a file that did not end is not finished.
    assert_eq!(
        writer.write(b"more", &never()).expect_err("failed").kind(),
        ErrorKind::TimedOut
    );
    assert!(writer.finish(&end(0o644, None), &never()).meta.is_err());
    drop(writer);
    wait_for_removal(&server);
    assert!(server.stored()[0].bytes >= 64 * 1024);
}

#[test]
fn a_cancel_while_the_server_does_not_read_ends_the_write_at_once() {
    let (_client, server, fs) = mute_after(64 * 1024);
    let mut writer = fs.create_new(&path(FILE), 0o600).expect("created");
    let cancel = AtomicBool::new(false);
    let stopped = std::thread::scope(|scope| {
        let handle = scope.spawn(|| write_until_it_fails(&mut *writer, &cancel));

        wait_until("the server to have what it reads", || {
            server.stored().first().is_some_and(|stored| stored.bytes >= 64 * 1024)
        });

        let started = Instant::now();

        cancel.store(true, Ordering::Relaxed);

        let error = handle.join().expect("the writer thread");

        (error, started.elapsed())
    });

    assert_eq!(stopped.0.kind(), ErrorKind::Interrupted);
    assert!(stopped.1 < Duration::from_secs(1), "{:?}", stopped.1);
    drop(writer);
    wait_for_removal(&server);
}

#[test]
fn a_name_a_listing_hides_is_found_by_asking_for_it_and_is_not_made_again() {
    // The listing has no `.x` (as `vsftpd` hides names that start with a dot), and the server says it is a file of 5 bytes;
    // nothing else is there.
    let (_client, server, fs) = site(
        Script::new()
            .features(&["EPSV", "SIZE", "MDTM"])
            .only_names(&[".x"])
            .listing("-rw-r--r-- 1 u g 5 Jan 01 2024 a.txt\r\n"),
    );
    let found = fs.lstat(&path("/.x")).expect("looked").expect("it is there");

    assert_eq!((found.kind, found.size), (RemoteKind::File, 0));
    assert_eq!(fs.lstat(&path("/none.txt")).expect("looked"), None);

    let error = fs.create_new(&path("/.x"), 0o600).map(|_| ()).expect_err("taken");

    assert_eq!(error.kind(), ErrorKind::AlreadyExists);
    assert_eq!(count(&server, "STOR"), 0, "{:?}", server.commands());
}
