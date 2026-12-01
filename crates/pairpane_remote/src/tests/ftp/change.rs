//! What changes the names on an FTP server (`libunftp`): a rename that never replaces, folders (one, and `a/b/c` as the
//! app makes them), the removal of a file, of a folder, and of a tree by a delete job, with `MLST` and without it. What
//! the server refuses in odd ways is in `change_script`.

use std::fs;
use std::io::ErrorKind;
use std::sync::Arc;

use pairpane_core::model::{Outcome, RemoteProtocol};
use pairpane_core::ops::{Request, make_server_folders, rename_on_server};
use pairpane_core::vfs::RemoteFs;
use pretty_assertions::assert_eq;

use super::jobs::Jobs;
use super::{Ftp, names};
use crate::tests::down_rig::tree;
use crate::tests::path;

const TAKEN: &str = "An item with that name already exists.";
const GONE: &str = "This item or its folder no longer exists.";

/// A server whose features (`MLST` or not) are as `hidden` says, and a site of it over FTPS.
fn site(hidden: &[&str]) -> (Ftp, Arc<dyn RemoteFs>) {
    let ftp = Ftp::offered();

    ftp.pool.hide_ftp_features(hidden);

    let fs = ftp.fs(RemoteProtocol::Ftps);

    (ftp, fs)
}

/// Names of the folder `up` of the tests below that are taken: a file, a folder.
const TAKEN_PAIRS: [(&str, &str); 4] = [("a", "b"), ("a", "folder"), ("folder", "b"), ("folder", "folder")];

/// The error of renaming `from` to `to` (in `up`), which must be that the name is taken.
fn taken_rename(fs: &dyn RemoteFs, from: &str, to: &str) -> std::io::Error {
    let error = rename_on_server(fs, &path("/up"), from, to).expect_err("taken");

    assert_eq!(error.kind(), ErrorKind::AlreadyExists, "{from} onto {to}");

    error
}

#[test]
fn a_file_and_a_folder_are_renamed() {
    for hidden in [&[][..], &["MLST"]] {
        let (ftp, fs) = site(hidden);

        ftp.server.put("up/a.txt", b"file");
        ftp.server.put("up/dir/inner.txt", b"inside");

        rename_on_server(&*fs, &path("/up"), "a.txt", "b.txt").expect("a file");
        rename_on_server(&*fs, &path("/up"), "dir", "folder").expect("a folder");

        assert_eq!(
            tree(&ftp.server.root().join("up")),
            ["b.txt", "folder/", "folder/inner.txt"],
            "{hidden:?}"
        );
        assert_eq!(fs::read(ftp.server.root().join("up/b.txt")).expect("file"), b"file");
    }
}

#[test]
fn a_rename_onto_a_name_that_is_taken_is_already_exists_and_changes_nothing() {
    for hidden in [&[][..], &["MLST"]] {
        let (ftp, fs) = site(hidden);

        ftp.server.put("up/a", b"a");
        ftp.server.put("up/b", b"b");
        fs::create_dir_all(ftp.server.root().join("up/folder/inner")).expect("folder");

        for (from, to) in TAKEN_PAIRS {
            let error = taken_rename(&*fs, from, to);

            assert_eq!(error.to_string(), TAKEN, "{from} onto {to} {hidden:?}");
            ftp.assert_clean(&error);

            // The call of the files themselves says the same, in its own words.
            let direct = fs.rename(&path(&format!("/up/{from}")), &path(&format!("/up/{to}")));

            assert_eq!(direct.expect_err("taken").kind(), ErrorKind::AlreadyExists);
        }

        assert_eq!(fs::read(ftp.server.root().join("up/b")).expect("file"), b"b");
        assert_eq!(
            tree(&ftp.server.root().join("up")),
            ["a", "b", "folder/", "folder/inner/"],
            "{hidden:?}"
        );
    }
}

#[test]
fn an_item_that_is_gone_is_not_found_whether_it_is_renamed_or_removed() {
    for hidden in [&[][..], &["MLST"]] {
        let (ftp, fs) = site(hidden);

        ftp.server.put("up/keep", b"x");

        let error = rename_on_server(&*fs, &path("/up"), "missing", "new").expect_err("gone");

        assert_eq!((error.kind(), error.to_string().as_str()), (ErrorKind::NotFound, GONE));
        ftp.assert_clean(&error);

        for error in [
            fs.rename(&path("/up/missing"), &path("/up/new")).expect_err("gone"),
            fs.remove_file(&path("/up/missing")).expect_err("gone"),
            fs.remove_dir(&path("/up/missing")).expect_err("gone"),
        ] {
            assert_eq!(error.kind(), ErrorKind::NotFound, "{hidden:?}");
            ftp.assert_clean(&error);
        }

        assert_eq!(names(&*fs, "/up"), ["keep"]);
    }
}

#[test]
fn folders_are_made_one_inside_the_other_and_an_existing_last_one_is_already_exists() {
    for hidden in [&[][..], &["MLST"]] {
        let (ftp, fs) = site(hidden);

        ftp.server.put("up/keep", b"x");

        assert_eq!(make_server_folders(&*fs, &path("/up"), "a/b/c").expect("made"), "a");
        assert_eq!(
            tree(&ftp.server.root().join("up")),
            ["a/", "a/b/", "a/b/c/", "keep"],
            "{hidden:?}"
        );

        // The folders on the way are used as they are; the last one must be new.
        assert_eq!(make_server_folders(&*fs, &path("/up"), "a/b/d").expect("made"), "a");

        let error = make_server_folders(&*fs, &path("/up"), "a/b/c").expect_err("taken");

        assert_eq!(
            (error.kind(), error.to_string().as_str()),
            (ErrorKind::AlreadyExists, TAKEN)
        );

        let error = make_server_folders(&*fs, &path("/up"), "keep").expect_err("a file is there");

        assert_eq!(error.kind(), ErrorKind::AlreadyExists);
        assert_eq!(
            tree(&ftp.server.root().join("up")),
            ["a/", "a/b/", "a/b/c/", "a/b/d/", "keep"]
        );
    }
}

#[test]
fn a_folder_made_directly_is_there_and_a_taken_name_is_already_exists() {
    for hidden in [&[][..], &["MLST"]] {
        let (ftp, fs) = site(hidden);

        ftp.server.put("file.txt", b"x");
        ftp.server.put("dir/inner.txt", b"x");

        fs.make_dir(&path("/new"), 0o755).expect("made");
        assert!(ftp.server.root().join("new").is_dir());

        for taken in ["/file.txt", "/dir", "/new"] {
            let error = fs.make_dir(&path(taken), 0o755).expect_err("taken");

            assert_eq!(error.kind(), ErrorKind::AlreadyExists, "{taken} {hidden:?}");
            ftp.assert_clean(&error);
        }

        // Nowhere to make it.
        let error = fs.make_dir(&path("/none/deeper"), 0o755).expect_err("no folder above");

        assert_ne!(error.kind(), ErrorKind::AlreadyExists);
        ftp.assert_clean(&error);
        assert_eq!(names(&*fs, "/"), ["dir", "file.txt", "new"]);
    }
}

#[cfg(unix)]
#[test]
fn a_folder_made_has_the_mode_that_was_asked_when_the_server_has_site_chmod() {
    use std::os::unix::fs::PermissionsExt;

    let (ftp, fs) = site(&[]);

    fs.make_dir(&path("/private"), 0o750).expect("made");

    assert_eq!(
        fs::metadata(ftp.server.root().join("private"))
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777,
        0o750
    );
}

#[test]
fn files_and_folders_are_removed_and_what_cannot_be_removed_is_not_not_found() {
    for hidden in [&[][..], &["MLST"]] {
        let (ftp, fs) = site(hidden);

        ftp.server.put("a.txt", b"x");
        ftp.server.put("dir/inner.txt", b"x");
        ftp.server.put("empty/.keep", b"");
        fs::remove_file(ftp.server.root().join("empty/.keep")).expect("emptied");

        fs.remove_file(&path("/a.txt")).expect("a file");
        fs.remove_dir(&path("/empty")).expect("a folder");

        // A folder with something in it, a file taken for a folder, a folder taken for a file: refused, and it is still there.
        for error in [
            fs.remove_dir(&path("/dir")).expect_err("not empty"),
            fs.remove_file(&path("/dir")).expect_err("a folder"),
            fs.remove_dir(&path("/dir/inner.txt")).expect_err("a file"),
        ] {
            assert_ne!(error.kind(), ErrorKind::NotFound, "{hidden:?}");
            ftp.assert_clean(&error);
        }

        assert_eq!(tree(ftp.server.root()), ["dir/", "dir/inner.txt"], "{hidden:?}");
    }
}

#[test]
fn a_delete_job_removes_a_tree_a_file_and_an_empty_folder() {
    for hidden in [&[][..], &["MLST"]] {
        let (ftp, fs) = site(hidden);
        let jobs = Jobs::new();

        ftp.server.put("data/tree/a.txt", b"alpha");
        ftp.server.put("data/tree/deep/b.bin", &[1; 70_000]);
        ftp.server.put("data/tree/deep/more/c.txt", b"c");
        ftp.server.put("data/file.txt", b"x");
        ftp.server.put("data/keep.txt", b"keep");
        fs::create_dir_all(ftp.server.root().join("data/empty")).expect("folder");

        let ended = jobs.run(Request::remote_delete(
            Arc::clone(&fs),
            path("/data"),
            ["tree", "file.txt", "empty"].map(str::to_owned).to_vec(),
        ));

        assert_eq!(
            (ended.outcome, ended.skipped, ended.errors.len()),
            (Outcome::Done, 0, 0),
            "{hidden:?}: {:?}",
            ended.errors
        );
        assert_eq!(tree(ftp.server.root()), ["data/", "data/keep.txt"], "{hidden:?}");
    }
}

#[test]
fn what_the_looks_remembered_of_a_folder_is_forgotten_when_something_changes_in_it() {
    // Without `MLST` a look at a name reads the listing of its folder, and keeps it for a moment.
    let (ftp, fs) = site(&["MLST"]);

    ftp.server.put("up/a.txt", b"x");

    assert!(fs.lstat(&path("/up/a.txt")).expect("looked").is_some());
    fs.remove_file(&path("/up/a.txt")).expect("removed");
    assert_eq!(
        fs.lstat(&path("/up/a.txt")).expect("looked"),
        None,
        "the listing from before was not used"
    );

    fs.make_dir(&path("/up/new"), 0o755).expect("made");
    assert!(fs.lstat(&path("/up/new")).expect("looked").is_some());
}
