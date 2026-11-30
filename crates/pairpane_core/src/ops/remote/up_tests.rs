//! A copy from a folder of this computer to a server: what lands, with which mode and time, what is skipped, and how a
//! file is written (to a temporary file that is never visible under the target name).

use std::fs;
use std::sync::{Arc, Mutex};

use pretty_assertions::assert_eq;

use crate::model::{Answer, OpKind, Outcome};

use super::super::testing::{Rig, copy, long_ago, modified, pattern, put, read, set_times, temp, tree};
use super::testing::{Fake, both_have_a, failure, said, send, upload};

#[test]
fn a_tree_is_copied_whole_with_the_times_of_the_files() {
    let local = temp();
    put(local.path(), "docs/a.txt", b"alpha");
    put(local.path(), "docs/deep/b.bin", &pattern(700_000));
    put(local.path(), "c.txt", b"c");
    for path in ["docs/a.txt", "docs/deep", "docs"] {
        set_times(&local.path().join(path), long_ago());
    }
    let server = Fake::new();

    let ended = send(&mut Rig::new(), OpKind::Copy, &server, local.path(), &["docs", "c.txt"]);

    assert_eq!(ended.outcome, Outcome::Done);
    assert_eq!((ended.skipped, ended.errors.len()), (0, 0), "{:?}", said(&ended));
    assert_eq!(
        tree(&server.at("")),
        ["c.txt", "docs/", "docs/a.txt", "docs/deep/", "docs/deep/b.bin"]
    );
    assert_eq!(read(&server.at("docs/deep/b.bin")), pattern(700_000));
    assert_eq!(modified(&server.at("docs/a.txt")), long_ago());
    assert_eq!(
        modified(&server.at("docs")),
        long_ago(),
        "a folder is given its time last"
    );
    assert_eq!(tree(local.path()).len(), 5, "a copy leaves this computer as it was");
    assert_eq!(server.writers(), 0);
}

#[cfg(unix)]
#[test]
fn the_mode_of_a_file_or_folder_is_its_own_without_the_special_bits() {
    use std::os::unix::fs::PermissionsExt;

    let local = temp();
    put(local.path(), "tool/run.sh", b"program");
    put(local.path(), "tool/note.txt", b"x");
    for (path, mode) in [("tool/run.sh", 0o4755), ("tool/note.txt", 0o640), ("tool", 0o750)] {
        fs::set_permissions(local.path().join(path), fs::Permissions::from_mode(mode)).expect("mode");
    }
    let server = Fake::new();

    send(&mut Rig::new(), OpKind::Copy, &server, local.path(), &["tool"]);

    let mode = |name: &str| fs::metadata(server.at(name)).expect("item").permissions().mode() & 0o7777;
    assert_eq!(mode("tool/run.sh"), 0o755, "no setuid on the server");
    assert_eq!(mode("tool/note.txt"), 0o640);
    assert_eq!(mode("tool"), 0o750, "the folder is private until its contents are in");
}

#[test]
fn a_file_is_written_to_a_private_temporary_file_and_never_appears_under_its_name_before_it_is_whole() {
    let local = temp();
    put(local.path(), "a.txt", b"whole");
    let server = Fake::new();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (root, into) = (server.at(""), Arc::clone(&seen));

    server.switch(|switches| {
        switches.at_first_write = Some(Arc::new(move || {
            into.lock().expect("names").extend(tree(&root));
        }));
    });

    let ended = send(&mut Rig::new(), OpKind::Copy, &server, local.path(), &["a.txt"]);
    let names = seen.lock().expect("names").clone();

    assert_eq!(ended.outcome, Outcome::Done);
    assert_eq!(names.len(), 2, "the probe and the temporary file: {names:?}");
    assert!(!names.contains(&"a.txt".to_owned()), "{names:?}");
    assert!(names.iter().any(|name| is_hidden(name, "-probe")), "{names:?}");
    assert!(names.iter().any(|name| is_hidden(name, ".part")), "{names:?}");
    assert_eq!(tree(&server.at("")), ["a.txt"], "neither is left");
}

/// Whether `name` is `.pairpane-`, sixteen hex digits, and `ending`: random, and saying nothing of this computer.
fn is_hidden(name: &str, ending: &str) -> bool {
    name.strip_prefix(".pairpane-")
        .and_then(|rest| rest.strip_suffix(ending))
        .is_some_and(|token| token.len() == 16 && token.chars().all(|char| char.is_ascii_hexdigit()))
}

#[cfg(unix)]
#[test]
fn the_temporary_file_is_made_with_mode_600_and_given_its_mode_when_it_is_whole() {
    use std::os::unix::fs::PermissionsExt;

    let local = temp();
    put(local.path(), "a.txt", b"whole");
    fs::set_permissions(local.path().join("a.txt"), fs::Permissions::from_mode(0o644)).expect("mode");
    let server = Fake::new();
    let modes = Arc::new(Mutex::new(Vec::new()));
    let (root, into) = (server.at(""), Arc::clone(&modes));

    server.switch(|switches| {
        switches.at_first_write = Some(Arc::new(move || {
            for name in tree(&root).iter().filter(|name| name.ends_with(".part")) {
                let mode = fs::metadata(root.join(name)).expect("file").permissions().mode() & 0o777;
                into.lock().expect("modes").push(mode);
            }
        }));
    });

    send(&mut Rig::new(), OpKind::Copy, &server, local.path(), &["a.txt"]);

    assert_eq!(*modes.lock().expect("modes"), [0o600]);
    assert_eq!(
        fs::metadata(server.at("a.txt")).expect("file").permissions().mode() & 0o777,
        0o644
    );
}

#[test]
fn an_empty_file_and_one_larger_than_a_packet_are_whole_however_the_server_takes_them() {
    let local = temp();
    put(local.path(), "empty", b"");
    put(local.path(), "big.bin", &pattern(2_500_000));
    let server = Fake::new();

    let ended = send(
        &mut Rig::new(),
        OpKind::Copy,
        &server,
        local.path(),
        &["empty", "big.bin"],
    );

    assert_eq!(ended.outcome, Outcome::Done);
    assert_eq!(read(&server.at("empty")), b"");
    assert_eq!(read(&server.at("big.bin")), pattern(2_500_000));
}

#[cfg(unix)]
#[test]
fn links_and_special_files_are_skipped_and_counted_never_followed() {
    let local = temp();
    put(local.path(), "d/real.txt", b"real");
    std::os::unix::fs::symlink("real.txt", local.path().join("d/link")).expect("link");
    std::os::unix::fs::symlink("d", local.path().join("toplink")).expect("link");
    super::super::testing::make_fifo(&local.path().join("d/pipe"));
    let server = Fake::new();

    let ended = send(&mut Rig::new(), OpKind::Copy, &server, local.path(), &["d", "toplink"]);

    assert_eq!(ended.outcome, Outcome::Done);
    assert_eq!(ended.skipped, 3, "the link, the pipe and the link of the job");
    assert_eq!(tree(&server.at("")), ["d/", "d/real.txt"], "a link is never followed");
}

// macOS disks refuse a name that is not valid UTF-8, so only Linux can hold one.
#[cfg(target_os = "linux")]
#[test]
fn a_name_that_is_not_text_is_an_error_of_its_item_only() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let local = temp();
    put(local.path(), "d/ok.txt", b"ok");
    fs::write(local.path().join(OsStr::from_bytes(b"d/bad-\xff.txt")), b"x").expect("file");
    let server = Fake::new();

    let ended = send(&mut Rig::new(), OpKind::Copy, &server, local.path(), &["d"]);

    assert_eq!(said(&ended), ["the name is not valid text"]);
    assert_eq!(tree(&server.at("")), ["d/", "d/ok.txt"]);
}

#[test]
fn a_file_that_is_gone_is_reported_and_the_others_go_on() {
    let local = temp();
    put(local.path(), "here.txt", b"x");
    let server = Fake::new();

    let ended = send(
        &mut Rig::new(),
        OpKind::Copy,
        &server,
        local.path(),
        &["gone.txt", "here.txt"],
    );

    assert_eq!(ended.outcome, Outcome::Done);
    assert_eq!(ended.errors[0].path, "gone.txt");
    assert_eq!(tree(&server.at("")), ["here.txt"]);
}

#[test]
fn a_verified_copy_is_read_back_and_one_the_server_stored_differently_is_not_kept() {
    let local = temp();
    put(local.path(), "a.bin", &pattern(300_000));
    let server = Fake::new();
    let mut request = upload(OpKind::Copy, &server, "/", local.path(), &["a.bin"]);
    request.verify = true;

    let ended = Rig::new().run(request.clone());
    assert_eq!(ended.outcome, Outcome::Done);
    assert_eq!(read(&server.at("a.bin")), pattern(300_000));

    fs::remove_file(server.at("a.bin")).expect("removed");
    server.switch(|switches| switches.corrupt_writes = true);
    let ended = Rig::new().run(request);

    assert_eq!(said(&ended), ["the copy does not match the original"]);
    assert_eq!(
        tree(&server.at("")),
        Vec::<String>::new(),
        "nothing under the name, no temporary file"
    );
    assert_eq!(server.writers(), 0);
}

/// A verified upload of the file `a.bin` that the server's owner may not read, as the local file's mode says (a test cannot read
/// such a file here, so the mode is given by a hook): the read-back needs a mode it can read, and the file keeps that one. It is
/// never given its own mode by its path afterwards: what is at that path can be another file by then.
#[cfg(unix)]
mod unreadable_by_its_owner {
    use std::os::unix::fs::PermissionsExt;

    use super::{Fake, OpKind, Outcome, Rig, assert_eq, fs, pattern, put, read, said, temp, upload};

    fn verified(server: &std::sync::Arc<Fake>, local: &tempfile::TempDir) -> crate::ops::Request {
        let mut request = upload(OpKind::Copy, server, "/", local.path(), &["a.bin"]);
        request.verify = true;

        request
    }

    #[test]
    fn a_file_without_the_mode_to_read_it_is_verified_and_keeps_the_mode_that_the_check_needed() {
        let local = temp();
        put(local.path(), "a.bin", &pattern(100_000));
        let server = Fake::new();

        let ended = Rig::hooked(|hooks| hooks.upload_mode = Some(0o200)).run(verified(&server, &local));

        assert_eq!(ended.outcome, Outcome::Done);
        assert_eq!(
            said(&ended),
            ["It was copied, but it keeps the permission to be read by its owner, which the check needed"]
        );
        assert_eq!(
            fs::metadata(server.at("a.bin")).expect("file").permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(read(&server.at("a.bin")), pattern(100_000));
    }

    #[test]
    fn a_file_that_its_owner_may_read_is_given_no_note() {
        let local = temp();
        put(local.path(), "a.bin", &pattern(1_000));
        let server = Fake::new();

        let ended = Rig::hooked(|hooks| hooks.upload_mode = Some(0o640)).run(verified(&server, &local));

        assert_eq!(said(&ended), Vec::<String>::new());
        assert_eq!(
            fs::metadata(server.at("a.bin")).expect("file").permissions().mode() & 0o777,
            0o640
        );
    }
}

#[test]
fn the_probe_is_gone_when_the_job_ends_not_a_moment_after() {
    for fails_to_remove in [false, true] {
        let local = temp();
        put(local.path(), "a.txt", b"a");
        let server = Fake::new();
        // A discard is done in the background; a removal that fails is left to it, and is no error of an item.
        server.switch(|switches| {
            switches.slow_discard = true;
            switches.fail_remove = fails_to_remove;
        });

        let ended = send(&mut Rig::new(), OpKind::Copy, &server, local.path(), &["a.txt"]);

        assert_eq!(ended.outcome, Outcome::Done);
        assert_eq!(said(&ended), Vec::<String>::new(), "fails to remove: {fails_to_remove}");
        if !fails_to_remove {
            assert_eq!(
                tree(&server.at("")),
                ["a.txt"],
                "the folder shows no probe the moment the job ended"
            );
        }
    }
}

#[test]
fn a_server_that_takes_no_mode_or_time_keeps_the_file_and_says_so() {
    let local = temp();
    put(local.path(), "a.txt", b"a");
    let server = Fake::new();
    server.switch(|switches| switches.refuse_setstat = true);

    let ended = send(&mut Rig::new(), OpKind::Copy, &server, local.path(), &["a.txt"]);

    assert_eq!(ended.outcome, Outcome::Done);
    assert_eq!(
        said(&ended),
        ["It was copied, but the server did not take its permissions or time"]
    );
    assert_eq!(read(&server.at("a.txt")), b"a");
}

#[test]
fn a_folder_whose_mode_and_time_the_server_does_not_take_is_reported_and_its_files_stay() {
    let local = temp();
    put(local.path(), "d/a.txt", b"a");
    let server = Fake::new();
    server.switch(|switches| switches.refuse_folder_meta = true);

    let ended = send(&mut Rig::new(), OpKind::Copy, &server, local.path(), &["d"]);

    assert_eq!(ended.outcome, Outcome::Done);
    assert_eq!(ended.errors[0].path, "d");
    assert!(said(&ended)[0].starts_with("The folder was copied, but the server did not take its permissions or time"));
    assert_eq!(read(&server.at("d/a.txt")), b"a");
}

#[test]
fn a_server_that_cannot_make_files_fails_the_job_before_anything_is_changed() {
    let local = temp();
    put(local.path(), "a.txt", b"a");
    let server = Fake::new();
    server.switch(|switches| switches.create_errors = [Some(std::io::ErrorKind::PermissionDenied)].into());

    let ended = send(&mut Rig::new(), OpKind::Copy, &server, local.path(), &["a.txt"]);

    assert_eq!(
        failure(&ended),
        "Nothing was copied: the folder on the server cannot be written to"
    );
    assert_eq!(tree(&server.at("")), Vec::<String>::new());
    assert_eq!(tree(local.path()), ["a.txt"]);
}

#[test]
fn uploads_to_one_server_queue_behind_each_other_and_a_local_copy_runs_beside_them() {
    let (server, local) = both_have_a();
    let other = temp();
    put(other.path(), "b.txt", b"b");
    let (source, target) = (temp(), temp());
    put(source.path(), "c.txt", b"c");
    let mut rig = Rig::new();

    let first = rig.start(upload(OpKind::Copy, &server, "/", local.path(), &["a.txt"]));
    let question = rig.wait_conflict(first);
    let second = rig.start(upload(OpKind::Copy, &server, "/", other.path(), &["b.txt"]));
    let copied = rig.run(copy(source.path(), &["c.txt"], target.path()));

    assert_eq!(
        copied.outcome,
        Outcome::Done,
        "the copy on this computer is not held up by the upload"
    );
    assert_eq!(read(&target.path().join("c.txt")), b"c");

    rig.drain();
    assert_eq!(rig.ended_count(second), 0);
    assert!(!server.at("b.txt").exists(), "the second upload waits for the first");

    rig.engine
        .answer(first, question.question, Answer::Skip, false)
        .expect("an open question");

    assert_eq!(rig.wait_ended(first).outcome, Outcome::Done);
    assert_eq!(rig.wait_ended(second).outcome, Outcome::Done);
    assert_eq!(read(&server.at("b.txt")), b"b");
}
