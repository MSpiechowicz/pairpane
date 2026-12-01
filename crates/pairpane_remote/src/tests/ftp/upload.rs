//! Uploads to an FTP server through the real engine (`pairpane_core::ops::Engine`) from a temporary folder, to the in-process
//! server (`libunftp`) over FTPS and plain FTP: bytes, names, conflicts, a read-back, modes, and a cancel. That server has no
//! `MFMT`, so each file whose time was asked for is told of as copied without it, and no more. What a server does wrong is in
//! `upload_hostile`.

use std::fs;
use std::sync::Arc;
use std::time::{Duration, Instant};

use pairpane_core::model::{Answer, OpKind, Outcome, RemoteProtocol};
use pairpane_core::vfs::RemoteFs;
use pretty_assertions::assert_eq;

use super::jobs::{Jobs, assert_only_not_kept, binary, settled};
use super::{Ftp, assert_clean};
use crate::tests::down_rig::{tree, wait_until};
use crate::tests::transfer_fs::pattern;

/// Names that a command line, a listing or a shell could take wrongly.
const AWKWARD: [&str; 6] = [
    "sp ace.txt",
    "two  spaces  .txt",
    "ünï ✓.txt",
    "it's (1) [x] #1 %41; 'q'.txt",
    "-rf.txt",
    "back`tick$HOME&.txt",
];

/// The local folder of `jobs` holds a tree with files of every kind: text, bytes of every value, nothing, a large one, and
/// names that are awkward. Returns the paths that a job that copies them reports, sorted.
pub(super) fn put_tree(jobs: &Jobs) -> Vec<String> {
    jobs.put_local("tree/a.txt", b"alpha");
    jobs.put_local("tree/deep/binary.bin", &binary());
    jobs.put_local("tree/deep/empty.txt", b"");
    jobs.put_local("big.bin", &pattern(1_500_001));

    for name in AWKWARD {
        jobs.put_local(&format!("odd/{name}"), name.as_bytes());
    }

    let mut paths: Vec<String> = jobs
        .local_tree()
        .iter()
        .map(|path| path.trim_end_matches('/').to_owned())
        .collect();

    paths.sort();

    paths
}

/// Makes the server's folder `data`.
pub(super) fn make_data(ftp: &Ftp) {
    fs::create_dir_all(ftp.server.root().join("data")).expect("the target folder");
}

/// What the server holds in `data` is what the local folder holds, byte for byte.
pub(super) fn assert_same(ftp: &Ftp, jobs: &Jobs) {
    let local = jobs.local_tree();
    let expected: Vec<&str> = local.iter().map(String::as_str).collect();

    settled(&ftp.server.root().join("data"), &expected);

    for name in local.iter().filter(|name| !name.ends_with('/')) {
        let (here, there) = (jobs.local(name), ftp.server.root().join("data").join(name));

        assert!(
            fs::read(&here).expect("file") == fs::read(&there).expect("file"),
            "{name} is not as it was sent"
        );
    }
}

fn site(ftp: &Ftp, protocol: RemoteProtocol) -> Arc<dyn RemoteFs> {
    make_data(ftp);

    ftp.fs(protocol)
}

#[test]
fn a_tree_is_uploaded_byte_for_byte_over_ftps_and_plain_ftp() {
    for protocol in [RemoteProtocol::Ftps, RemoteProtocol::Ftp] {
        let ftp = Ftp::offered();
        let jobs = Jobs::new();
        let paths = put_tree(&jobs);
        let fs = site(&ftp, protocol);
        let ended = jobs.run(jobs.upload(OpKind::Copy, &fs, "/data", &["tree", "big.bin", "odd"]));
        let told: Vec<&str> = paths.iter().map(String::as_str).collect();

        assert_only_not_kept(&ended, &told);
        assert_same(&ftp, &jobs);
        assert_eq!(
            fs::read(ftp.server.root().join("data/tree/deep/empty.txt")).expect("file"),
            b"",
            "{protocol:?}"
        );
        assert_eq!(
            jobs.local_tree().len(),
            told.len(),
            "a copy leaves this computer as it was"
        );
    }
}

#[test]
fn a_verified_upload_reads_the_files_back_and_passes() {
    for protocol in [RemoteProtocol::Ftps, RemoteProtocol::Ftp] {
        let ftp = Ftp::offered();
        let jobs = Jobs::new();
        let paths = put_tree(&jobs);
        let fs = site(&ftp, protocol);
        let mut request = jobs.upload(OpKind::Copy, &fs, "/data", &["tree", "big.bin", "odd"]);

        request.verify = true;

        let ended = jobs.run(request);
        let told: Vec<&str> = paths.iter().map(String::as_str).collect();

        assert_only_not_kept(&ended, &told);
        assert_same(&ftp, &jobs);
        assert!(
            ftp.server.connections() >= 1,
            "{protocol:?}: the files were read back through the site"
        );
    }
}

/// A server with `a.txt` of "old" and `b.txt` that is not in the way, and a local folder with `a.txt` of "new content" and `c.txt`.
fn with_a_taken_name() -> (Ftp, Jobs, Arc<dyn RemoteFs>) {
    let ftp = Ftp::offered();
    let jobs = Jobs::new();

    ftp.server.put("data/a.txt", b"old");
    ftp.server.put("data/b.txt", b"b");
    jobs.put_local("a.txt", b"new content");
    jobs.put_local("c.txt", b"c");

    let fs = ftp.fs(RemoteProtocol::Ftps);

    (ftp, jobs, fs)
}

#[test]
fn a_name_the_server_has_is_asked_about_and_each_answer_is_followed() {
    for (answer, skipped, held) in [
        (
            Answer::Overwrite,
            0,
            &[("a.txt", &b"new content"[..]), ("b.txt", b"b"), ("c.txt", b"c")][..],
        ),
        (
            Answer::Rename,
            0,
            &[
                ("a (2).txt", b"new content"),
                ("a.txt", b"old"),
                ("b.txt", b"b"),
                ("c.txt", b"c"),
            ],
        ),
        (Answer::Skip, 1, &[("a.txt", b"old"), ("b.txt", b"b"), ("c.txt", b"c")]),
    ] {
        let (ftp, jobs, fs) = with_a_taken_name();
        let job = jobs.start(jobs.upload(OpKind::Copy, &fs, "/data", &["a.txt", "c.txt"]));
        let question = jobs.conflict(job);

        assert_eq!(question.name, "a.txt");
        assert_eq!((question.source.size, question.target.size), (11, 3), "{answer:?}");
        jobs.answer(&question, answer);

        let ended = jobs.ended(job);

        assert_eq!((&ended.outcome, ended.skipped), (&Outcome::Done, skipped), "{answer:?}");

        // Nothing but the files: no probe, no temporary file, and no old file that a replacement moved aside.
        let names: Vec<&str> = held.iter().map(|(name, _)| *name).collect();

        settled(&ftp.server.root().join("data"), &names);

        for (name, content) in held {
            assert_eq!(
                fs::read(ftp.server.root().join("data").join(name)).expect("file"),
                *content,
                "{answer:?} {name}"
            );
        }
    }
}

#[cfg(unix)]
mod modes {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use pairpane_core::model::{OpKind, RemoteProtocol};
    use pretty_assertions::assert_eq;

    use super::{assert_only_not_kept, assert_same, site};
    use crate::test_server::ftp::FtpSettings;
    use crate::tests::ftp::Ftp;
    use crate::tests::ftp::jobs::Jobs;
    use crate::tests::up_rig::set_mode;

    fn mode_on_server(ftp: &Ftp, name: &str) -> u32 {
        fs::metadata(ftp.server.root().join("data").join(name))
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777
    }

    fn put_modes(jobs: &Jobs) {
        for (name, mode) in [
            ("tree/a.txt", 0o751),
            ("tree/deep/b.bin", 0o640),
            ("tree/deep/empty.txt", 0o600),
        ] {
            set_mode(&jobs.put_local(name, name.as_bytes()), mode);
        }

        // The folders last: nothing is put in them after they are made unwritable for others.
        set_mode(&jobs.local("tree"), 0o750);
        set_mode(&jobs.local("tree/deep"), 0o710);
    }

    /// Uploads the tree of [`put_modes`]: whatever the modes, the server cannot set the time of any of it, and says nothing
    /// else is wrong.
    fn upload_modes(ftp: &Ftp, jobs: &Jobs) {
        let fs = site(ftp, RemoteProtocol::Ftps);
        let ended = jobs.run(jobs.upload(OpKind::Copy, &fs, "/data", &["tree"]));
        let told = [
            "tree",
            "tree/a.txt",
            "tree/deep",
            "tree/deep/b.bin",
            "tree/deep/empty.txt",
        ];

        assert_only_not_kept(&ended, &told);
    }

    #[test]
    fn modes_are_given_with_site_chmod_and_the_time_is_told_of() {
        let ftp = Ftp::offered();
        let jobs = Jobs::new();

        put_modes(&jobs);
        upload_modes(&ftp, &jobs);

        for (name, mode) in [
            ("tree/a.txt", 0o751),
            ("tree/deep/b.bin", 0o640),
            ("tree/deep/empty.txt", 0o600),
            ("tree", 0o750),
            ("tree/deep", 0o710),
        ] {
            assert_eq!(mode_on_server(&ftp, name), mode, "{name}");
        }
    }

    #[test]
    fn a_server_without_site_chmod_keeps_the_files_and_says_the_mode_was_not_kept() {
        let ftp = Ftp::new(FtpSettings {
            chmod: false,
            ..FtpSettings::default()
        });
        let jobs = Jobs::new();

        put_modes(&jobs);

        // No file is private here: one that is has its own test.
        set_mode(&jobs.local("tree/deep/empty.txt"), 0o644);
        upload_modes(&ftp, &jobs);
        assert_same(&ftp, &jobs);
        assert_ne!(
            mode_on_server(&ftp, "tree/a.txt"),
            0o751,
            "a file's mode is the server's own"
        );
    }
}

#[test]
fn a_file_over_a_folder_of_the_server_fails_its_item_and_nothing_of_the_job_is_left() {
    let ftp = Ftp::offered();
    let jobs = Jobs::new();

    ftp.server.put("data/tree", b"I am a file");
    jobs.put_local("tree/a.txt", b"alpha");
    jobs.put_local("c.txt", b"c");

    let fs = ftp.fs(RemoteProtocol::Ftps);
    let job = jobs.start(jobs.upload(OpKind::Copy, &fs, "/data", &["tree", "c.txt"]));
    let ended = jobs.ended(job);

    let mut failed = ended.failed();

    failed.sort_unstable();

    assert_eq!(ended.outcome, Outcome::Done);
    assert_eq!(failed, ["c.txt", "tree"], "{:?}", ended.errors);
    assert!(
        ended
            .errors
            .iter()
            .any(|item| item.error.message == "a file or link on the server has the name of this folder"),
        "{:?}",
        ended.errors
    );
    assert_eq!(fs::read(ftp.server.root().join("data/c.txt")).expect("file"), b"c");
    assert_eq!(
        fs::read(ftp.server.root().join("data/tree")).expect("file"),
        b"I am a file"
    );

    assert_eq!(settled_names(&ftp), ["c.txt", "tree"]);
}

/// What `data` holds once nothing of the job's is in it any more: the names, with no probe or temporary file.
fn settled_names(ftp: &Ftp) -> Vec<String> {
    let data = ftp.server.root().join("data");

    wait_until("the temporary files to be gone", || {
        tree(&data).iter().all(|name| !name.contains(".pairpane-"))
    });

    tree(&data)
}

#[test]
fn a_cancel_in_the_middle_of_the_files_ends_the_job_and_leaves_no_temporary_file() {
    let ftp = Ftp::offered();
    let jobs = Jobs::new();

    for number in 0..40 {
        jobs.put_local(&format!("many/f{number:02}.bin"), &pattern(400_000));
    }

    let fs = site(&ftp, RemoteProtocol::Ftps);
    let data = ftp.server.root().join("data");
    let job = jobs.start(jobs.upload(OpKind::Copy, &fs, "/data", &["many"]));

    // The first temporary file of a file that is on its way (the probe is made first, and is not one).
    wait_until("a file to be on its way", || {
        tree(&data).iter().any(|name| name.ends_with(".part"))
    });

    let started = Instant::now();

    jobs.cancel(job);

    let ended = jobs.ended(job);

    assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
    // A cancel that came after the last file is not one: the job is done, and everything is there.
    assert!(matches!(ended.outcome, Outcome::Cancelled | Outcome::Done), "{ended:?}");

    let names = settled_names(&ftp);

    assert!(names.len() < 41, "{}", names.len());
    assert_clean(&std::io::Error::other("none"), ftp.server.port(), &[]);

    // The site works after the cancel.
    assert!(fs.read_dir(&crate::tests::path("/data"), &Default::default()).is_ok());
}
