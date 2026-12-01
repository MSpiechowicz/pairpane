//! What a listing and its calls return from a real FTP server: through `MLSD` and, with `MLST` taken away, through `LIST`;
//! with `EPSV` and with `PASV`; for names that a command line or a pattern could misread.

use std::io::ErrorKind;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use pairpane_core::model::RemoteProtocol;
use pairpane_core::vfs::{RemoteFs, RemoteKind};
use pretty_assertions::assert_eq;

use super::{Ftp, list, list_error, names, read_file};
use crate::tests::down_rig::{LONG_AGO, set_times};
use crate::tests::path;

/// A server and a connected FTPS site that is taken not to list the features `hidden`.
fn session(hidden: &[&str]) -> (Ftp, Arc<dyn RemoteFs>) {
    let ftp = Ftp::offered();

    ftp.pool.hide_ftp_features(hidden);

    let fs = ftp.fs(RemoteProtocol::Ftps);

    (ftp, fs)
}

/// The names of files and folders that a command, a path or a pattern could mistake.
#[cfg(not(windows))]
const AWKWARD: &[&str] = &[
    "a b.txt",
    "star*.txt",
    "br[ack]et.txt",
    "-dash.txt",
    "ünï-日本.txt",
    "semi;colon=eq.txt",
    "q?mark.txt",
    "two  spaces.txt",
];

/// The same, without the characters that a Windows file system cannot hold in a name (`*` and `?`): the test server keeps
/// its files in one.
#[cfg(windows)]
const AWKWARD: &[&str] = &[
    "a b.txt",
    "br[ack]et.txt",
    "-dash.txt",
    "ünï-日本.txt",
    "semi;colon=eq.txt",
    "per%cent{brace}.txt",
    "two  spaces.txt",
];

fn put_tree(ftp: &Ftp) {
    ftp.server.put("docs/notes.txt", b"twelve bytes");
    ftp.server.put("docs/sub/inner.txt", b"x");
    ftp.server.put("docs/empty.txt", b"");
    set_times(&ftp.server.root().join("docs/notes.txt"));
}

fn assert_tree(fs: &dyn RemoteFs, exact_times: bool) {
    let entries = list(fs, "/docs");

    assert_eq!(
        entries.iter().map(|entry| entry.name.as_str()).collect::<Vec<_>>(),
        ["empty.txt", "notes.txt", "sub"]
    );

    let (empty, notes, sub) = (&entries[0].meta, &entries[1].meta, &entries[2].meta);

    assert_eq!((empty.kind, empty.size), (RemoteKind::File, 0));
    assert_eq!((notes.kind, notes.size), (RemoteKind::File, 12));
    assert_eq!(sub.kind, RemoteKind::Dir);

    if exact_times {
        assert_eq!(notes.modified_ms, Some(LONG_AGO as i64 * 1000));
    } else {
        assert!(notes.modified_ms.is_some(), "the time of a file");
    }

    assert_eq!(names(fs, "/docs/sub"), ["inner.txt"]);
    assert_eq!(names(fs, "/"), ["docs"]);
}

#[test]
fn a_listing_through_mlsd_has_kinds_sizes_and_times() {
    let (ftp, fs) = session(&[]);

    put_tree(&ftp);
    assert_tree(&*fs, true);
}

#[test]
fn a_listing_through_list_has_the_same_names_kinds_and_sizes() {
    let (ftp, fs) = session(&["MLST"]);

    put_tree(&ftp);
    assert_tree(&*fs, false);
}

#[test]
fn passive_mode_without_epsv_lists_and_sends_files_too() {
    for hidden in [&["EPSV"][..], &["EPSV", "MLST"]] {
        let (ftp, fs) = session(hidden);

        put_tree(&ftp);
        assert_tree(&*fs, hidden.len() == 1);
        assert_eq!(
            read_file(&*fs, "/docs/notes.txt").expect("a file"),
            b"twelve bytes",
            "{hidden:?}"
        );
    }
}

#[test]
fn awkward_names_are_listed_looked_at_and_read_as_they_are() {
    for hidden in [&[][..], &["MLST"]] {
        let (ftp, fs) = session(hidden);

        for name in AWKWARD {
            ftp.server.put(&format!("odd/{name}"), name.as_bytes());
            ftp.server.put(&format!("odd {name}/inside.txt"), b"in a folder");
        }

        let listed = names(&*fs, "/odd");
        let mut expected: Vec<String> = AWKWARD.iter().map(|name| (*name).to_owned()).collect();

        expected.sort();

        assert_eq!(listed, expected, "{hidden:?}");

        for name in AWKWARD {
            let file = format!("/odd/{name}");
            let meta = fs.stat(&path(&file)).expect("looked").expect("there");

            assert_eq!(
                (meta.kind, meta.size),
                (RemoteKind::File, name.len() as u64),
                "{name} {hidden:?}"
            );
            assert_eq!(
                read_file(&*fs, &file).expect("a file"),
                name.as_bytes(),
                "{name} {hidden:?}"
            );
            assert_eq!(
                names(&*fs, &format!("/odd {name}")),
                ["inside.txt"],
                "{name} {hidden:?}"
            );
        }
    }
}

#[cfg(unix)]
#[test]
fn links_are_links_and_are_followed_to_folders_and_files() {
    use std::os::unix::fs::symlink;

    // `LIST` is the only listing of this server that shows a link (its `MLSD` calls a link a file).
    let (ftp, fs) = session(&["MLST"]);
    let root = ftp.server.root();

    ftp.server.put("real/file.txt", b"through a link");
    ftp.server.put("real/sub/inner.txt", b"x");
    symlink("real/file.txt", root.join("to-file")).expect("link");
    symlink("real/sub", root.join("to-folder")).expect("link");
    symlink("real/missing", root.join("dangling")).expect("link");

    let entries = list(&*fs, "/");
    let kind = |name: &str| entries.iter().find(|entry| entry.name == name).expect(name).meta.kind;

    assert_eq!(kind("real"), RemoteKind::Dir);
    assert_eq!(kind("to-file"), RemoteKind::Link);
    assert_eq!(kind("to-folder"), RemoteKind::Link);
    assert_eq!(kind("dangling"), RemoteKind::Link);
    assert_eq!(
        fs.lstat(&path("/to-file")).expect("looked").expect("there").kind,
        RemoteKind::Link
    );
    assert_eq!(fs.read_link(&path("/to-file")).expect("a target"), "real/file.txt");
    assert_eq!(fs.read_link(&path("/to-folder")).expect("a target"), "real/sub");

    let folder = fs.stat(&path("/to-folder")).expect("looked").expect("there");
    let file = fs.stat(&path("/to-file")).expect("looked").expect("there");

    assert_eq!(folder.kind, RemoteKind::Dir);
    // (This server's `SIZE` of a link is the length of the link itself, also for one that leads nowhere: the size of a file
    // that a link leads to, and a link that leads nowhere, are not looked at.)
    assert_eq!(file.kind, RemoteKind::File);
    assert_eq!(
        names(&*fs, "/to-folder"),
        ["inner.txt"],
        "a link to a folder is followed"
    );
    assert_eq!(read_file(&*fs, "/to-file").expect("a file"), b"through a link");
}

#[test]
fn looks_say_what_is_there_and_what_is_not() {
    for hidden in [&[][..], &["MLST"]] {
        let (ftp, fs) = session(hidden);

        ftp.server.put("a/b.txt", b"12345");

        let root = fs.lstat(&path("/")).expect("looked").expect("there");
        let folder = fs.lstat(&path("/a")).expect("looked").expect("there");
        let file = fs.stat(&path("/a/b.txt")).expect("looked").expect("there");

        assert_eq!(
            (root.kind, folder.kind),
            (RemoteKind::Dir, RemoteKind::Dir),
            "{hidden:?}"
        );
        assert_eq!((file.kind, file.size), (RemoteKind::File, 5), "{hidden:?}");
        assert!(file.modified_ms.is_some(), "{hidden:?}");
        assert_eq!(fs.lstat(&path("/a/none.txt")).expect("looked"), None, "{hidden:?}");
        assert_eq!(fs.stat(&path("/none/b.txt")).expect("looked"), None, "{hidden:?}");
    }
}

#[test]
fn a_folder_that_is_not_there_is_not_found_and_a_file_is_not_listed() {
    for hidden in [&[][..], &["MLST"][..]] {
        let (ftp, fs) = session(hidden);

        ftp.server.put("a.txt", b"x");

        for (dir, kind, text) in [
            ("/missing", ErrorKind::NotFound, "no such file or folder"),
            ("/a.txt", ErrorKind::NotADirectory, "this is not a folder"),
        ] {
            let error = list_error(&*fs, dir);

            assert_eq!(
                (error.kind(), error.to_string().as_str()),
                (kind, text),
                "{dir} {hidden:?}"
            );
            ftp.assert_clean(&error);
        }

        // The connection is still good after the refusals.
        assert_eq!(names(&*fs, "/"), ["a.txt"]);
    }
}

#[test]
fn a_listing_that_is_cancelled_stops_with_interrupted() {
    let (ftp, fs) = session(&[]);

    ftp.server.put("a.txt", b"x");

    let error = fs.read_dir(&path("/"), &AtomicBool::new(true)).expect_err("cancelled");

    assert_eq!(error.kind(), ErrorKind::Interrupted);
    assert_eq!(names(&*fs, "/"), ["a.txt"], "the site is still usable");
}

#[test]
fn the_nothing_that_changes_the_server_is_done_in_this_version() {
    let (ftp, fs) = session(&[]);

    ftp.server.put("a.txt", b"x");

    let unsupported = |result: std::io::Result<()>| {
        assert_eq!(result.expect_err("refused").kind(), ErrorKind::Unsupported);
    };

    unsupported(fs.remove_file(&path("/a.txt")));
    unsupported(fs.remove_dir(&path("/")));
    unsupported(fs.make_dir(&path("/new"), 0o755));
    unsupported(fs.rename(&path("/a.txt"), &path("/b.txt")));
    unsupported(fs.create_new(&path("/new.txt"), 0o600).map(|_| ()));
    unsupported(fs.realpath(&path("/")).map(|_| ()));
    assert_eq!(names(&*fs, "/"), ["a.txt"]);
    assert_eq!(std::fs::read(ftp.server.root().join("a.txt")).expect("file"), b"x");
}
