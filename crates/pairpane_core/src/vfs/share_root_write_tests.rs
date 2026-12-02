//! What a paired device can write below a shared folder: new things only, nothing through a link, nothing hidden, and
//! nothing the caller's `may` does not allow.

use std::fs;
use std::io::{self, ErrorKind};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt, symlink};
use std::path::Path;

use pretty_assertions::assert_eq;

use super::RemoteKind;
use super::share_root::{Hidden, ItemId, ShareRoot, is_refused};
use super::share_root_tests::{assert_fixed, share};

fn allow(_: &ItemId) -> bool {
    true
}

fn mode_of(path: &Path) -> u32 {
    fs::symlink_metadata(path).expect("metadata").permissions().mode() & 0o7777
}

/// The error of a result that must be one, whatever the value is that it would have held.
trait Fails {
    fn error(self, what: &str) -> io::Error;
}

impl<T> Fails for io::Result<T> {
    fn error(self, what: &str) -> io::Error {
        match self {
            Ok(_) => panic!("{what}"),
            Err(error) => error,
        }
    }
}

fn kind_of(result: io::Result<impl Sized>) -> ErrorKind {
    result.error("an error").kind()
}

#[test]
fn a_new_file_is_made_private_and_never_through_a_link_at_its_name() {
    let root = tempfile::tempdir().expect("a folder");
    let share = share(&root);
    fs::write(root.path().join("old.txt"), b"old").expect("file");
    fs::write(root.path().join("outside"), b"outside").expect("file");
    symlink("outside", root.path().join("to-file")).expect("link");
    symlink("nowhere", root.path().join("dangling")).expect("link");

    let made = share.create_file(&["new.txt"], &allow).expect("a new file");

    let on_disk = fs::metadata(root.path().join("new.txt")).expect("the file is there");
    assert_eq!(on_disk.permissions().mode() & 0o777, 0o600);
    assert_eq!(on_disk.len(), 0);

    for taken in ["old.txt", "to-file", "dangling", "new.txt"] {
        let error = share.create_file(&[taken], &allow).error("taken");

        assert_eq!(error.kind(), ErrorKind::AlreadyExists, "{taken}");
        assert_fixed(&error, &root);
    }

    assert_eq!(fs::read(root.path().join("outside")).expect("outside"), b"outside");
    assert!(!root.path().join("nowhere").exists());
    assert_eq!(fs::read(root.path().join("old.txt")).expect("old"), b"old");

    // The id it tells is what the file is when something asks about it.
    assert_eq!(share.remove_file(&["new.txt"], &allow).expect("removed"), *made.id());
}

#[test]
fn a_folder_on_the_way_that_is_a_link_or_hidden_refuses_every_write() {
    let root = tempfile::tempdir().expect("a folder");
    fs::create_dir_all(root.path().join("real/sub")).expect("folders");
    fs::write(root.path().join("real/f"), b"f").expect("file");
    symlink("real", root.path().join("link")).expect("link");
    fs::create_dir_all(root.path().join("data/inside")).expect("hidden folder");
    fs::write(root.path().join("data/f"), b"f").expect("file");
    let hidden = Hidden::of(&[&root.path().join("data")]).expect("hidden");
    let share = ShareRoot::open_hiding(root.path(), &hidden).expect("a share root");
    let (mode_before, time_before) = {
        let meta = fs::metadata(root.path().join("real/sub")).expect("metadata");
        (meta.permissions().mode(), meta.mtime())
    };

    for (way, kind) in [("link", ErrorKind::InvalidInput), ("data", ErrorKind::NotFound)] {
        assert_eq!(kind_of(share.create_file(&[way, "x"], &allow)), kind, "{way}");
        assert_eq!(kind_of(share.make_dir(&[way, "x"], 0o755, &allow)), kind, "{way}");
        assert_eq!(kind_of(share.remove_file(&[way, "f"], &allow)), kind, "{way}");
        assert_eq!(kind_of(share.remove_dir(&[way, "sub"], &allow)), kind, "{way}");
        assert_eq!(kind_of(share.remove_dir(&[way, "inside"], &allow)), kind, "{way}");
        assert_eq!(kind_of(share.rename(&[way, "f"], "g", &allow)), kind, "{way}");
        assert_eq!(
            kind_of(share.set_folder_meta(&[way, "sub"], 0o700, Some(5), &allow)),
            kind,
            "{way}"
        );
    }

    assert!(!root.path().join("real/x").exists());
    assert!(!root.path().join("data/x").exists());
    assert!(root.path().join("real/f").exists());
    assert!(root.path().join("real/sub").exists());
    assert!(root.path().join("data/f").exists());
    assert!(root.path().join("data/inside").exists());
    assert!(!root.path().join("real/g").exists());

    let meta = fs::metadata(root.path().join("real/sub")).expect("metadata");
    assert_eq!((meta.permissions().mode(), meta.mtime()), (mode_before, time_before));
}

/// What the process mask takes away from the bits a folder is asked for.
fn umask() -> u32 {
    let made = tempfile::tempdir().expect("a folder");
    let probe = made.path().join("probe");

    fs::DirBuilder::new().mode(0o777).create(&probe).expect("folder");

    0o777 & !(fs::metadata(&probe).expect("metadata").permissions().mode() & 0o777)
}

#[test]
fn an_unfinished_file_is_removed_but_not_one_swapped_in_at_its_name() {
    let root = tempfile::tempdir().expect("a folder");
    let share = share(&root);

    let mut made = share.create_file(&["half"], &allow).expect("a new file");
    made.write_all(b"some of it").expect("write");
    drop(made);

    assert!(!root.path().join("half").exists());

    let mut made = share.create_file(&["swapped"], &allow).expect("a new file");
    made.write_all(b"mine").expect("write");
    fs::remove_file(root.path().join("swapped")).expect("someone removes it");
    fs::write(root.path().join("swapped"), b"someone else's").expect("and puts their own");
    drop(made);

    assert_eq!(fs::read(root.path().join("swapped")).expect("kept"), b"someone else's");
}

#[test]
fn finish_keeps_nine_bits_sets_the_time_and_keeps_the_file() {
    let root = tempfile::tempdir().expect("a folder");
    fs::create_dir(root.path().join("in")).expect("folder");
    let share = share(&root);

    let mut made = share.create_file(&["in", "f"], &allow).expect("a new file");
    made.write_all(b"hello ").expect("write");
    made.write_all(b"world").expect("write");
    let written = made.finish(0o4755, Some(1_000_000_000), true).expect("finish");

    assert_eq!(written.meta.kind, RemoteKind::File);
    assert_eq!(written.meta.size, 11);
    assert_eq!(written.meta.mode, Some(0o755));
    assert_eq!(written.meta.modified_ms, Some(1_000_000_000_000));
    assert!(written.meta_set);
    assert!(written.synced);

    let path = root.path().join("in/f");
    assert_eq!(fs::read(&path).expect("kept"), b"hello world");
    assert_eq!(mode_of(&path), 0o755);
    assert_eq!(fs::metadata(&path).expect("metadata").mtime(), 1_000_000_000);

    let without = share.create_file(&["in", "g"], &allow).expect("a new file");
    let written = without.finish(0o640, None, false).expect("finish");

    assert_eq!(written.meta.mode, Some(0o640));
    assert!(written.meta_set);
    assert!(!written.synced);
    assert!(root.path().join("in/g").exists());
}

#[test]
fn a_file_is_not_removed_as_a_folder_and_a_full_folder_is_not_empty() {
    let root = tempfile::tempdir().expect("a folder");
    fs::create_dir_all(root.path().join("full/inner")).expect("folders");
    fs::create_dir(root.path().join("empty")).expect("folder");
    fs::write(root.path().join("file"), b"x").expect("file");
    symlink("empty", root.path().join("link")).expect("link");
    let share = share(&root);

    assert_eq!(kind_of(share.remove_file(&["empty"], &allow)), ErrorKind::IsADirectory);
    assert_eq!(kind_of(share.remove_dir(&["file"], &allow)), ErrorKind::NotADirectory);
    assert_eq!(kind_of(share.remove_dir(&["link"], &allow)), ErrorKind::NotADirectory);
    assert_eq!(
        kind_of(share.remove_dir(&["full"], &allow)),
        ErrorKind::DirectoryNotEmpty
    );
    assert_eq!(kind_of(share.remove_file(&["nothing"], &allow)), ErrorKind::NotFound);
    assert_eq!(kind_of(share.remove_file(&[], &allow)), ErrorKind::InvalidInput);
    assert_eq!(kind_of(share.remove_dir(&[], &allow)), ErrorKind::InvalidInput);
    assert!(root.path().join("empty").is_dir());
    assert!(root.path().join("full/inner").is_dir());
    assert!(root.path().join("file").is_file());

    let id = share.make_dir(&["scratch"], 0o755, &allow).expect("a folder");
    assert_eq!(share.remove_dir(&["scratch"], &allow).expect("removed"), id);
    assert!(!root.path().join("scratch").exists());
    share.remove_dir(&["empty"], &allow).expect("removed");
    share.remove_dir(&["full", "inner"], &allow).expect("removed");
    share.remove_file(&["file"], &allow).expect("removed");

    // A link goes as itself, and what it led to stays.
    fs::create_dir(root.path().join("empty")).expect("folder");
    share.remove_file(&["link"], &allow).expect("removed");
    assert!(fs::symlink_metadata(root.path().join("link")).is_err());
    assert!(root.path().join("empty").is_dir());
    assert!(!root.path().join("file").exists());
}

#[test]
fn rename_never_replaces_and_stays_in_its_folder() {
    let root = tempfile::tempdir().expect("a folder");
    fs::create_dir_all(root.path().join("d/e")).expect("folders");
    fs::write(root.path().join("d/a"), b"a").expect("file");
    fs::write(root.path().join("d/b"), b"b").expect("file");
    symlink("a", root.path().join("d/l")).expect("link");
    let share = share(&root);

    let error = share.rename(&["d", "a"], "b", &allow).error("taken");
    assert_eq!(error.kind(), ErrorKind::AlreadyExists);
    assert_fixed(&error, &root);
    assert_eq!(
        kind_of(share.rename(&["d", "a"], "l", &allow)),
        ErrorKind::AlreadyExists
    );
    assert_eq!(fs::read(root.path().join("d/a")).expect("a"), b"a");
    assert_eq!(fs::read(root.path().join("d/b")).expect("b"), b"b");

    for not_a_name in ["x/y", "..", ".", "", "/etc/x"] {
        assert_eq!(
            kind_of(share.rename(&["d", "a"], not_a_name, &allow)),
            ErrorKind::InvalidInput,
            "{not_a_name:?}"
        );
    }
    assert_eq!(kind_of(share.rename(&[], "x", &allow)), ErrorKind::InvalidInput);
    assert_eq!(
        kind_of(share.rename(&["d", "nothing"], "x", &allow)),
        ErrorKind::NotFound
    );
    assert!(!root.path().join("x").exists());

    let (before, after) = share.rename(&["d", "a"], "c", &allow).expect("renamed");
    assert_eq!(before, after);
    assert_eq!(fs::read(root.path().join("d/c")).expect("c"), b"a");
    assert!(!root.path().join("d/a").exists());

    // A folder and a link are renamed as themselves.
    share.rename(&["d", "e"], "f", &allow).expect("folder");
    share.rename(&["d", "l"], "m", &allow).expect("link");
    assert!(root.path().join("d/f").is_dir());
    assert_eq!(fs::read_link(root.path().join("d/m")).expect("a link"), Path::new("a"));
}

#[test]
fn a_refused_may_changes_nothing() {
    let root = tempfile::tempdir().expect("a folder");
    fs::create_dir_all(root.path().join("d")).expect("folder");
    fs::write(root.path().join("f"), b"f").expect("file");
    let share = share(&root);
    let before = mode_of(&root.path().join("d"));
    let refuse = |_: &ItemId| false;

    let refusals = [
        share.remove_file(&["f"], &refuse).error("refused"),
        share.remove_dir(&["d"], &refuse).error("refused"),
        share.rename(&["f"], "g", &refuse).error("refused"),
        share.set_folder_meta(&["d"], 0o700, Some(7), &refuse).error("refused"),
    ];

    for error in &refusals {
        assert_eq!(error.kind(), ErrorKind::PermissionDenied);
        assert!(is_refused(error), "{error}");
        assert_fixed(error, &root);
    }
    assert!(!is_refused(&io::Error::from(ErrorKind::PermissionDenied)));
    assert!(root.path().join("f").is_file());
    assert!(root.path().join("d").is_dir());
    assert!(!root.path().join("g").exists());
    assert_eq!(mode_of(&root.path().join("d")), before);

    // `may` is asked about the very item, by what it is.
    let mine = share.make_dir(&["mine"], 0o755, &allow).expect("made");
    let only_mine = |id: &ItemId| *id == mine;

    assert!(is_refused(&share.remove_dir(&["d"], &only_mine).error("not mine")));
    assert_eq!(share.rename(&["mine"], "yours", &only_mine).expect("mine").0, mine);
    assert_eq!(share.remove_dir(&["yours"], &only_mine).expect("mine"), mine);
}

#[test]
fn hidden_entries_are_not_there_for_remove_rename_or_meta() {
    let root = tempfile::tempdir().expect("a folder");
    fs::create_dir_all(root.path().join("data")).expect("hidden folder");
    fs::write(root.path().join("shown"), b"x").expect("file");
    let hidden = Hidden::of(&[&root.path().join("data")]).expect("hidden");
    let share = ShareRoot::open_hiding(root.path(), &hidden).expect("a share root");
    let never = |_: &ItemId| -> bool { panic!("a hidden entry is not asked about") };

    assert_eq!(kind_of(share.remove_dir(&["data"], &never)), ErrorKind::NotFound);
    assert_eq!(kind_of(share.remove_file(&["data"], &never)), ErrorKind::NotFound);
    assert_eq!(
        kind_of(share.rename(&["data"], "elsewhere", &never)),
        ErrorKind::NotFound
    );
    assert_eq!(
        kind_of(share.set_folder_meta(&["data"], 0o700, None, &never)),
        ErrorKind::NotFound
    );
    assert!(root.path().join("data").is_dir());
    assert!(!root.path().join("elsewhere").exists());

    // What is not hidden next to it is there.
    share.rename(&["shown"], "renamed", &allow).expect("renamed");
    assert!(root.path().join("renamed").is_file());
}

#[test]
fn folder_meta_is_set_on_the_folder_never_through_a_link() {
    let root = tempfile::tempdir().expect("a folder");
    fs::create_dir(root.path().join("d")).expect("folder");
    fs::set_permissions(root.path().join("d"), fs::Permissions::from_mode(0o755)).expect("mode");
    fs::write(root.path().join("file"), b"x").expect("file");
    symlink("d", root.path().join("l")).expect("link");
    let share = share(&root);

    share
        .set_folder_meta(&["d"], 0o4750, Some(1_000_000_000), &allow)
        .expect("meta");

    assert_eq!(mode_of(&root.path().join("d")), 0o750);
    assert_eq!(
        fs::metadata(root.path().join("d")).expect("metadata").mtime(),
        1_000_000_000
    );

    let error = share.set_folder_meta(&["l"], 0o700, Some(5), &allow).error("a link");
    assert_eq!(error.kind(), ErrorKind::InvalidInput);
    assert_fixed(&error, &root);
    assert_eq!(mode_of(&root.path().join("d")), 0o750);
    assert_eq!(
        fs::metadata(root.path().join("d")).expect("metadata").mtime(),
        1_000_000_000
    );

    assert_eq!(
        kind_of(share.set_folder_meta(&["file"], 0o700, None, &allow)),
        ErrorKind::NotADirectory
    );
    assert_eq!(
        kind_of(share.set_folder_meta(&["nothing"], 0o700, None, &allow)),
        ErrorKind::NotFound
    );
    assert_eq!(
        kind_of(share.set_folder_meta(&[], 0o700, None, &allow)),
        ErrorKind::InvalidInput
    );
}

#[test]
fn a_new_folder_has_its_mode_and_an_id_and_replaces_nothing() {
    let root = tempfile::tempdir().expect("a folder");
    fs::write(root.path().join("file"), b"x").expect("file");
    symlink("elsewhere", root.path().join("link")).expect("link");
    let share = share(&root);

    let id = share.make_dir(&["closed"], 0o500, &allow).expect("a folder");

    assert_eq!(mode_of(&root.path().join("closed")) & 0o777, 0o500 & !umask());
    assert_eq!(share.remove_dir(&["closed"], &allow).expect("removed"), id);
    assert!(!root.path().join("closed").exists());
    share.make_dir(&["closed"], 0o500, &allow).expect("a folder again");
    for taken in ["file", "link", "closed"] {
        assert_eq!(
            kind_of(share.make_dir(&[taken], 0o755, &allow)),
            ErrorKind::AlreadyExists,
            "{taken}"
        );
    }
    assert_eq!(kind_of(share.make_dir(&[], 0o755, &allow)), ErrorKind::InvalidInput);
    assert_eq!(
        kind_of(share.make_dir(&["missing", "x"], 0o755, &allow)),
        ErrorKind::NotFound
    );
    assert!(!root.path().join("elsewhere").exists());
}

#[test]
fn the_inbox_is_made_one_level_private_and_a_link_or_file_there_is_refused() {
    let temp = tempfile::tempdir().expect("a folder");
    let hidden = Hidden::none();
    let inbox = temp.path().join("Inbox");

    let made = ShareRoot::open_or_make_no_follow(&inbox, &hidden).expect("made");
    assert_eq!(mode_of(&inbox), 0o700 & !umask());
    made.create_file(&["a"], &allow).expect("writable");

    // Opening it again takes it as it is.
    fs::write(inbox.join("kept"), b"kept").expect("file");
    ShareRoot::open_or_make_no_follow(&inbox, &hidden).expect("opened");
    assert_eq!(fs::read(inbox.join("kept")).expect("kept"), b"kept");

    // One level: the folder that should hold it is not made.
    let error = ShareRoot::open_or_make_no_follow(&temp.path().join("a/b/Inbox"), &hidden).error("no parent");
    assert_eq!(error.kind(), ErrorKind::NotFound);
    assert!(!temp.path().join("a").exists());

    // The folder that holds it may be reached through a link, the Inbox itself may not be one.
    fs::create_dir(temp.path().join("real")).expect("folder");
    symlink("real", temp.path().join("via")).expect("link");
    ShareRoot::open_or_make_no_follow(&temp.path().join("via/Box"), &hidden).expect("made through a parent link");
    assert!(temp.path().join("real/Box").is_dir());

    fs::create_dir(temp.path().join("elsewhere")).expect("folder");
    symlink("elsewhere", temp.path().join("LinkInbox")).expect("link");
    symlink("nowhere", temp.path().join("DanglingInbox")).expect("link");
    fs::write(temp.path().join("FileInbox"), b"x").expect("file");

    for refused in ["LinkInbox", "DanglingInbox", "FileInbox"] {
        let error = ShareRoot::open_or_make_no_follow(&temp.path().join(refused), &hidden).error("refused");

        assert_eq!(error.kind(), ErrorKind::PermissionDenied, "{refused}");
        assert_eq!(error.to_string(), "the Inbox is not a folder");
    }
    assert!(!temp.path().join("nowhere").exists());
    assert_eq!(fs::read_dir(temp.path().join("elsewhere")).expect("folder").count(), 0);

    let error = ShareRoot::open_or_make_no_follow(Path::new("relative/Inbox"), &hidden).error("not absolute");
    assert_eq!(error.kind(), ErrorKind::InvalidInput);
}

#[test]
fn an_inbox_inside_the_data_folder_is_not_there() {
    let temp = tempfile::tempdir().expect("a folder");
    fs::create_dir_all(temp.path().join("data/old")).expect("data folder");
    let hidden = Hidden::of(&[&temp.path().join("data")]).expect("hidden");

    for inbox in ["data/Inbox", "data/old", "data"] {
        let error = ShareRoot::open_or_make_no_follow(&temp.path().join(inbox), &hidden).error("hidden");

        assert_eq!(error.kind(), ErrorKind::NotFound, "{inbox}");
    }
    assert!(!temp.path().join("data/Inbox").exists());

    // Beside it, the Inbox is made as usual.
    ShareRoot::open_or_make_no_follow(&temp.path().join("Inbox"), &hidden).expect("made");
}

#[test]
fn the_space_of_the_disk_is_told_for_the_root_and_for_a_file() {
    let root = tempfile::tempdir().expect("a folder");
    let share = share(&root);

    let (free, total) = share.free_space().expect("space");
    assert!(total > 0 && free <= total);

    let made = share.create_file(&["f"], &allow).expect("a new file");
    let (free, total) = made.free_space().expect("space");
    assert!(total > 0 && free <= total);
}
