//! What a device can see of a shared folder: the names below the root, and never what a link leads to.

use std::fs;
use std::io;
use std::sync::atomic::AtomicBool;

use pretty_assertions::assert_eq;

use super::share_root::{Hidden, ShareRoot, meta_of};
use super::{RemoteEntry, RemoteKind};

fn tree() -> tempfile::TempDir {
    let root = tempfile::tempdir().expect("a folder");
    fs::create_dir_all(root.path().join("docs/deep")).expect("folders");
    fs::write(root.path().join("a.txt"), b"hello").expect("file");
    fs::write(root.path().join("docs/b.txt"), b"bye!").expect("file");

    root
}

pub(super) fn share(root: &tempfile::TempDir) -> ShareRoot {
    ShareRoot::open(root.path()).expect("a share root")
}

fn listed(share: &ShareRoot, names: &[&str]) -> Vec<(String, RemoteKind, u64)> {
    let mut entries: Vec<RemoteEntry> = share.read_dir(names, 100, &AtomicBool::new(false)).expect("a listing");
    entries.sort_by(|a, b| a.name.cmp(&b.name));

    entries
        .into_iter()
        .map(|entry| (entry.name, entry.meta.kind, entry.meta.size))
        .collect()
}

/// An error that tells nothing of where the share is or of what the system said.
pub(super) fn assert_fixed(error: &io::Error, root: &tempfile::TempDir) {
    let text = error.to_string();

    assert!(!text.contains(root.path().to_str().expect("utf-8")), "{text}");
    assert!(!text.contains("os error"), "{text}");
}

#[test]
fn the_root_and_its_folders_are_listed_with_what_each_entry_is() {
    let root = tree();
    let share = share(&root);

    assert_eq!(
        listed(&share, &[]),
        [
            ("a.txt".to_owned(), RemoteKind::File, 5),
            ("docs".to_owned(), RemoteKind::Dir, 0)
        ]
    );
    assert_eq!(
        listed(&share, &["docs"]),
        [
            ("b.txt".to_owned(), RemoteKind::File, 4),
            ("deep".to_owned(), RemoteKind::Dir, 0)
        ]
    );
}

#[test]
fn lstat_tells_a_file_a_folder_the_root_and_what_is_missing() {
    let root = tree();
    let share = share(&root);

    let file = share.lstat(&["docs", "b.txt"]).expect("lstat").expect("there");
    assert_eq!((file.kind, file.size), (RemoteKind::File, 4));
    assert!(file.modified_ms.is_some_and(|ms| ms > 0));

    let folder = share.lstat(&["docs"]).expect("lstat").expect("there");
    assert_eq!((folder.kind, folder.size), (RemoteKind::Dir, 0));

    let itself = share.lstat(&[]).expect("lstat").expect("there");
    assert_eq!(itself.kind, RemoteKind::Dir);

    assert_eq!(share.lstat(&["nothing"]).expect("lstat"), None);
    assert_eq!(share.lstat(&["docs", "nothing"]).expect("lstat"), None);
    assert_eq!(share.lstat(&["nothing", "below"]).expect("lstat"), None);
}

#[test]
fn a_file_opens_with_what_it_is_when_it_is_open() {
    let root = tree();
    let share = share(&root);

    let (mut file, meta) = share.open_file(&["docs", "b.txt"]).expect("an open file");
    let mut text = String::new();
    io::Read::read_to_string(&mut file, &mut text).expect("read");

    assert_eq!(text, "bye!");
    assert_eq!((meta.kind, meta.size), (RemoteKind::File, 4));
    assert_eq!(meta_of(&file).expect("fstat"), meta);
    assert_eq!(share.lstat(&["docs", "b.txt"]).expect("lstat"), Some(meta));
}

#[test]
fn a_missing_file_or_a_folder_where_a_file_should_be_is_refused() {
    let root = tree();
    let share = share(&root);

    assert_eq!(
        share.open_file(&["docs", "nothing"]).expect_err("missing").kind(),
        io::ErrorKind::NotFound
    );
    assert_eq!(
        share.open_file(&["docs"]).expect_err("a folder").kind(),
        io::ErrorKind::InvalidInput
    );
    assert_eq!(
        share.open_file(&[]).expect_err("no name").kind(),
        io::ErrorKind::InvalidInput
    );
    assert_eq!(
        share.open_file(&["a.txt", "b"]).expect_err("through a file").kind(),
        io::ErrorKind::InvalidInput
    );
    assert_eq!(
        share
            .read_dir(&["a.txt"], 10, &AtomicBool::new(false))
            .expect_err("a file")
            .kind(),
        io::ErrorKind::InvalidInput
    );
}

#[test]
fn names_that_are_not_plain_are_refused_before_anything_is_touched() {
    let root = tree();
    let share = share(&root);
    let cancel = AtomicBool::new(false);

    for names in [
        &[".."][..],
        &["docs", ".."],
        &["."],
        &[""],
        &["docs", ""],
        &["a\0b"],
        &["docs/deep"],
        &["/etc"],
    ] {
        let error = share.lstat(names).expect_err("lstat");
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{names:?}");
        assert_fixed(&error, &root);

        assert!(share.read_dir(names, 10, &cancel).is_err(), "{names:?}");
        assert!(share.open_file(names).is_err(), "{names:?}");
    }

    // A backslash is a name on Unix and a separator on Windows.
    assert_eq!(share.lstat(&["a\\b"]).is_err(), cfg!(windows));
}

#[test]
fn a_share_root_must_be_an_absolute_local_folder() {
    let root = tree();

    for path in [
        std::path::PathBuf::from("relative"),
        root.path().join("..").join("up"),
        root.path().join("missing"),
        root.path().join("a.txt"),
    ] {
        let error = ShareRoot::open(&path).err().expect("refused");
        assert_fixed(&error, &root);
    }
}

#[test]
fn too_many_entries_is_an_error_and_so_is_a_cancel() {
    let root = tree();
    let share = share(&root);

    assert_eq!(share.read_dir(&[], 2, &AtomicBool::new(false)).expect("fits").len(), 2);

    let error = share
        .read_dir(&[], 1, &AtomicBool::new(false))
        .expect_err("over the cap");
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    assert_fixed(&error, &root);

    let error = share.read_dir(&[], 10, &AtomicBool::new(true)).expect_err("cancelled");
    assert_eq!(error.kind(), io::ErrorKind::Interrupted);
}

/// A share of `tree` that hides its `docs/deep` folder, which holds a file.
fn hiding(root: &tempfile::TempDir) -> (ShareRoot, Hidden) {
    fs::write(root.path().join("docs/deep/key.txt"), b"key").expect("file");

    let hidden = Hidden::of(&[&root.path().join("docs/deep")]).expect("a hidden folder");
    let share = ShareRoot::open_hiding(root.path(), &hidden).expect("a share root");

    (share, hidden)
}

#[test]
fn a_hidden_folder_is_not_listed_and_nothing_in_it_is_reached() {
    let root = tree();
    let (share, _) = hiding(&root);
    let cancel = AtomicBool::new(false);

    assert_eq!(listed(&share, &["docs"]), [("b.txt".to_owned(), RemoteKind::File, 4)]);

    assert_eq!(share.lstat(&["docs", "deep"]).expect("lstat"), None);
    assert_eq!(share.lstat(&["docs", "deep", "key.txt"]).expect("lstat"), None);
    assert_eq!(
        share
            .open_file(&["docs", "deep", "key.txt"])
            .expect_err("hidden")
            .kind(),
        io::ErrorKind::NotFound
    );
    assert_eq!(
        share.open_file(&["docs", "deep"]).expect_err("hidden").kind(),
        io::ErrorKind::NotFound
    );
    assert_eq!(
        share
            .read_dir(&["docs", "deep"], 10, &cancel)
            .expect_err("hidden")
            .kind(),
        io::ErrorKind::NotFound
    );

    // What is next to it is as it was.
    assert!(share.open_file(&["docs", "b.txt"]).is_ok());
}

#[test]
fn a_root_that_is_hidden_or_inside_a_hidden_folder_cannot_be_opened() {
    let root = tree();
    let (_, hidden) = hiding(&root);

    for path in [root.path().join("docs/deep"), root.path().join("docs/deep/inner")] {
        fs::create_dir_all(&path).expect("folders");

        let error = ShareRoot::open_hiding(&path, &hidden).err().expect("refused");
        assert_eq!(error.kind(), io::ErrorKind::NotFound, "{path:?}");
        assert_fixed(&error, &root);

        assert!(hidden.covers(&path), "{path:?}");
    }

    assert!(!hidden.covers(&root.path().join("docs")));
    assert!(!hidden.covers(&root.path().join("missing")));
    assert!(ShareRoot::open_hiding(&root.path().join("docs"), &hidden).is_ok());
}

#[test]
fn nothing_is_hidden_by_the_empty_set() {
    let root = tree();
    fs::write(root.path().join("docs/deep/key.txt"), b"key").expect("file");
    let share = ShareRoot::open_hiding(root.path(), &Hidden::none()).expect("a share root");

    assert_eq!(listed(&share, &["docs"]).len(), 2);
    assert!(share.open_file(&["docs", "deep", "key.txt"]).is_ok());
}

#[cfg(unix)]
mod unix {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{PermissionsExt, symlink};

    use pretty_assertions::assert_eq;

    use super::*;

    /// A share with a folder `outside` next to it that nothing in the share may reach, and links in the share to it.
    fn linked() -> (tempfile::TempDir, tempfile::TempDir) {
        let outside = tempfile::tempdir().expect("a folder");
        fs::write(outside.path().join("secret.txt"), b"secret").expect("file");

        let root = tree();
        symlink(outside.path().join("secret.txt"), root.path().join("leak.txt")).expect("link");
        symlink(outside.path(), root.path().join("out")).expect("link");
        symlink(root.path().join("docs"), root.path().join("inside")).expect("link");

        (root, outside)
    }

    #[test]
    fn the_permission_bits_are_the_nine_the_file_has() {
        let root = tree();
        fs::set_permissions(root.path().join("a.txt"), fs::Permissions::from_mode(0o4640)).expect("mode");

        let meta = share(&root).lstat(&["a.txt"]).expect("lstat").expect("there");

        assert_eq!(meta.mode, Some(0o640));
    }

    #[test]
    fn a_link_in_the_share_is_listed_as_a_link_and_never_opened() {
        let (root, _outside) = linked();
        let share = share(&root);

        let kinds: Vec<(String, RemoteKind)> = listed(&share, &[]).into_iter().map(|(n, k, _)| (n, k)).collect();
        for name in ["leak.txt", "out", "inside"] {
            assert!(kinds.contains(&(name.to_owned(), RemoteKind::Link)), "{name}");
        }

        for name in ["leak.txt", "out", "inside"] {
            let meta = share.lstat(&[name]).expect("lstat").expect("there");
            assert_eq!(meta.kind, RemoteKind::Link, "{name}");

            let error = share.open_file(&[name]).expect_err(name);
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{name}");
            assert_fixed(&error, &root);
        }
    }

    #[test]
    fn a_link_on_the_way_is_refused_even_when_it_leads_into_the_share() {
        let (root, _outside) = linked();
        let share = share(&root);
        let cancel = AtomicBool::new(false);

        for (link, name) in [("out", "secret.txt"), ("inside", "b.txt")] {
            let lstat = share.lstat(&[link, name]).expect_err("lstat");
            assert_eq!(lstat.kind(), io::ErrorKind::InvalidInput, "{link}");
            assert_fixed(&lstat, &root);

            assert!(share.read_dir(&[link], 10, &cancel).is_err(), "{link}");
            assert!(share.read_dir(&[link, "x"], 10, &cancel).is_err(), "{link}");
            assert!(share.open_file(&[link, name]).is_err(), "{link}");
        }
    }

    #[test]
    fn a_named_pipe_is_refused_and_never_waited_on() {
        let root = tree();
        let status = std::process::Command::new("mkfifo")
            .arg(root.path().join("pipe"))
            .status()
            .expect("mkfifo runs");
        assert!(status.success(), "mkfifo failed");
        let share = share(&root);

        assert_eq!(
            share.lstat(&["pipe"]).expect("lstat").expect("there").kind,
            RemoteKind::Other
        );

        let error = share.open_file(&["pipe"]).expect_err("a pipe");
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn a_root_reached_through_a_link_is_the_folder_it_leads_to() {
        let root = tree();
        let holder = tempfile::tempdir().expect("a folder");
        symlink(root.path(), holder.path().join("shared")).expect("link");

        let share = ShareRoot::open(&holder.path().join("shared")).expect("a share root");

        assert_eq!(listed(&share, &["docs"]).len(), 2);
        assert!(share.open_file(&["a.txt"]).is_ok());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_name_that_is_not_utf8_is_left_out_of_the_listing() {
        let root = tree();
        let odd = std::ffi::OsStr::from_bytes(b"caf\xe9.txt");
        fs::write(root.path().join(odd), b"x").expect("file");

        let names: Vec<String> = listed(&share(&root), &[]).into_iter().map(|(name, ..)| name).collect();

        assert_eq!(names, ["a.txt", "docs"]);
    }

    #[test]
    fn a_folder_that_is_not_picked_is_not_opened_through_a_link() {
        let root = tree();
        let holder = tempfile::tempdir().expect("a folder");
        symlink(root.path(), holder.path().join("inbox")).expect("link");
        symlink(root.path(), holder.path().join("through")).expect("link");
        fs::create_dir(holder.path().join("plain")).expect("folder");

        let at = |path: std::path::PathBuf| ShareRoot::open_hiding_no_follow(&path, &Hidden::none());

        // A picked folder may be a link to a folder; a folder that was not picked may not.
        assert!(ShareRoot::open(&holder.path().join("inbox")).is_ok());
        let refused = at(holder.path().join("inbox")).err().expect("refused");
        assert_eq!(refused.kind(), io::ErrorKind::NotFound);
        assert_fixed(&refused, &root);

        // A link above the folder is followed: only the folder itself is looked at.
        assert!(at(holder.path().join("plain")).is_ok());
        assert_eq!(
            listed(&at(root.path().join("docs")).expect("a share root"), &[]).len(),
            2
        );
        assert_eq!(
            at(holder.path().join("through/missing")).err().expect("missing").kind(),
            io::ErrorKind::NotFound
        );
    }

    #[test]
    fn folders_can_be_added_to_a_hidden_set_and_a_missing_one_is_left_out() {
        let root = tree();
        let before = Hidden::none();
        let after = before.with_existing(&[&root.path().join("docs"), &root.path().join("nothing")]);

        let share = ShareRoot::open_hiding(root.path(), &after).expect("a share root");
        let names: Vec<String> = listed(&share, &[]).into_iter().map(|(name, ..)| name).collect();

        assert_eq!(names, ["a.txt"]);
        assert_eq!(after.with_existing(&[&root.path().join("docs")]), after);
        assert_eq!(before, Hidden::none());
    }

    #[test]
    fn a_hidden_folder_is_hidden_by_what_it_is_and_not_by_the_path_that_leads_to_it() {
        let root = tree();
        let (_, hidden) = hiding(&root);
        let holder = tempfile::tempdir().expect("a folder");
        let cancel = AtomicBool::new(false);

        // A root that is a link to the hidden folder, and one that is a link to a folder above it.
        symlink(root.path().join("docs/deep"), holder.path().join("alias")).expect("link");
        symlink(root.path(), holder.path().join("above")).expect("link");

        assert_eq!(
            ShareRoot::open_hiding(&holder.path().join("alias"), &hidden)
                .err()
                .expect("refused")
                .kind(),
            io::ErrorKind::NotFound
        );
        assert!(hidden.covers(&holder.path().join("alias")));

        let above = ShareRoot::open_hiding(&holder.path().join("above"), &hidden).expect("a share root");
        assert_eq!(listed(&above, &["docs"]), [("b.txt".to_owned(), RemoteKind::File, 4)]);
        assert_eq!(above.lstat(&["docs", "deep"]).expect("lstat"), None);
        assert!(above.read_dir(&["docs", "deep"], 10, &cancel).is_err());
        assert!(above.open_file(&["docs", "deep", "key.txt"]).is_err());

        // A link in the share to the hidden folder is a link, which is never opened.
        symlink(root.path().join("docs/deep"), root.path().join("peek")).expect("link");
        let share = ShareRoot::open_hiding(root.path(), &hidden).expect("a share root");
        assert!(share.open_file(&["peek", "key.txt"]).is_err());
    }
}
