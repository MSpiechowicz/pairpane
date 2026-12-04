//! Tests of `clip_send` with files on the clipboard: the app's real link towards a device paired with it (see
//! `devices/fixtures.rs`), a fake clipboard that holds paths, and the transfer engine, whose jobs copy into the device's Inbox.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use pairpane_core::model::{ClipSendOutcome, IpcErrorCode, OpsEvent, Outcome, SiteId};
use pairpane_core::vfs::{RemoteEntry, RemoteFs, RemoteMeta, RemotePath};
use tauri::async_runtime::block_on;

#[cfg(unix)]
use super::files::group;
use super::files::queue_files;
use super::send;
#[cfg(unix)]
use crate::clipboard::backend::FileList;
use crate::clipboard::fake::Fake;
use crate::commands::devices::fixtures::{PEER_NAME, Rig};
use crate::commands::ops::Ops;
use crate::commands::ops::inbox_support::{added, names_in, wait_for_ends};
use crate::commands::ops::remote::Uploads;
use crate::commands::ops::tests::{running, wait_for};
use crate::error::{CommandError, CommandResult};

/// `clip_send` of `clipboard` to the peer, with the engine `ops`.
fn sent(rig: &Rig, clipboard: &Fake, ops: &Ops) -> CommandResult<ClipSendOutcome> {
    block_on(send(
        rig.app.clone(),
        clipboard.thread(),
        rig.peer_id(),
        ops,
        &rig.remotes,
    ))
}

fn said(error: &CommandError) -> String {
    serde_json::to_value(error).expect("json")["message"]
        .as_str()
        .expect("a text")
        .to_owned()
}

fn inbox(rig: &Rig) -> PathBuf {
    rig.area.path().join("inbox")
}

/// Sends `clipboard` to a fresh device, and waits for its one job to be done: the answer is `items` items, and the device.
fn sent_whole(clipboard: &Fake, items: u32) -> Rig {
    let (ops, _unused, events) = running();
    let rig = Rig::new();

    let answer = sent(&rig, clipboard, &ops).expect("sent");

    assert_eq!(answer, ClipSendOutcome::Files { items });
    assert_eq!(wait_for_ends(&events, 1), [Outcome::Done]);

    rig
}

/// A folder of this computer that holds the files `names` (each with its own name as its content).
fn folder_of(names: &[&str]) -> tempfile::TempDir {
    let folder = tempfile::tempdir().expect("folder");
    for name in names {
        std::fs::write(folder.path().join(name), name.as_bytes()).expect("file");
    }

    folder
}

/// The files `names` of `folder`, copied on a fake clipboard.
fn copied(folder: &Path, names: &[&str]) -> Fake {
    let clipboard = Fake::default();
    clipboard.copy_files(&names.iter().map(|name| folder.join(name)).collect::<Vec<_>>());

    clipboard
}

#[test]
fn files_of_one_folder_are_copied_into_the_inbox_and_the_originals_stay() {
    let (ops, _unused, events) = running();
    let rig = Rig::new();
    let source = folder_of(&["a.txt", "b.txt"]);
    let clipboard = copied(source.path(), &["a.txt", "b.txt"]);

    let answer = sent(&rig, &clipboard, &ops).expect("sent");

    assert_eq!(answer, ClipSendOutcome::Files { items: 2 });
    assert_eq!(wait_for_ends(&events, 1), [Outcome::Done]);
    assert_eq!(added(&events), 1, "one folder is one job");
    assert_eq!(std::fs::read(inbox(&rig).join("a.txt")).expect("file"), b"a.txt");
    assert_eq!(names_in(&inbox(&rig)), ["a.txt", "b.txt"]);
    assert_eq!(
        names_in(source.path()),
        ["a.txt", "b.txt"],
        "a copy keeps the originals"
    );
    assert_eq!(
        clipboard.state().concealment_checks,
        0,
        "files are not asked about the marks of a secret"
    );
}

#[test]
fn files_of_two_folders_are_two_jobs() {
    let (ops, _unused, events) = running();
    let rig = Rig::new();
    let (one, two) = (folder_of(&["a.txt", "c.txt"]), folder_of(&["b.txt"]));
    let clipboard = Fake::default();
    clipboard.copy_files(&[
        one.path().join("a.txt"),
        two.path().join("b.txt"),
        one.path().join("c.txt"),
    ]);

    let answer = sent(&rig, &clipboard, &ops).expect("sent");

    assert_eq!(answer, ClipSendOutcome::Files { items: 3 });
    assert_eq!(wait_for_ends(&events, 2), [Outcome::Done, Outcome::Done]);
    assert_eq!(added(&events), 2, "the third item joined the job of the first folder");
    assert_eq!(names_in(&inbox(&rig)), ["a.txt", "b.txt", "c.txt"]);
}

#[cfg(unix)]
#[test]
fn items_are_grouped_by_folder_in_the_order_the_folders_and_the_items_first_appear() {
    let list = FileList {
        paths: ["/x/a", "/y/b", "/x/c", "/x/a", "/z/d"]
            .iter()
            .map(PathBuf::from)
            .collect(),
        elsewhere: 0,
    };

    assert_eq!(
        group(&list).expect("grouped"),
        [
            ("/x".to_owned(), vec!["a".to_owned(), "c".to_owned()]),
            ("/y".to_owned(), vec!["b".to_owned()]),
            ("/z".to_owned(), vec!["d".to_owned()]),
        ]
    );
}

#[test]
fn a_folder_is_copied_with_what_is_in_it() {
    let source = tempfile::tempdir().expect("folder");
    std::fs::create_dir_all(source.path().join("album/inner")).expect("folders");
    std::fs::write(source.path().join("album/inner/x.txt"), b"deep").expect("file");

    let rig = sent_whole(&copied(source.path(), &["album"]), 1);

    assert_eq!(
        std::fs::read(inbox(&rig).join("album/inner/x.txt")).expect("file"),
        b"deep"
    );
}

#[test]
fn a_path_listed_twice_is_one_item() {
    let source = folder_of(&["a.txt"]);

    let rig = sent_whole(&copied(source.path(), &["a.txt", "a.txt"]), 1);

    assert_eq!(names_in(&inbox(&rig)), ["a.txt"]);
}

#[test]
fn a_name_that_the_inbox_has_is_asked_about_and_the_old_file_stays() {
    let (ops, _unused, events) = running();
    let rig = Rig::new();
    std::fs::create_dir_all(inbox(&rig)).expect("the Inbox");
    std::fs::write(inbox(&rig).join("a.txt"), b"old").expect("file");
    let source = folder_of(&["a.txt"]);

    sent(&rig, &copied(source.path(), &["a.txt"]), &ops).expect("sent");

    wait_for(&events, |event| matches!(event, OpsEvent::Conflict { .. }));
    assert_eq!(std::fs::read(inbox(&rig).join("a.txt")).expect("file"), b"old");
    ops.shutdown();
    assert_eq!(std::fs::read(inbox(&rig).join("a.txt")).expect("file"), b"old");
}

/// Files on the clipboard that are refused: the text told, and that the Inbox was not made and no job was queued.
fn refused(clipboard: &Fake, text: &str) {
    let (ops, _unused, events) = running();
    let rig = Rig::new();

    let error = sent(&rig, clipboard, &ops).expect_err("refused");

    assert_eq!(said(&error), text);
    assert_eq!(error.code(), IpcErrorCode::InvalidInput);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(added(&events), 0);
    assert!(!inbox(&rig).exists());
}

const NOT_FILES: &str = "Some items on the clipboard are not files on this computer.";

#[test]
fn a_list_that_names_something_that_is_not_a_file_here_is_refused() {
    let source = folder_of(&["a.txt"]);
    let clipboard = copied(source.path(), &["a.txt"]);
    clipboard.state().elsewhere = 1;

    refused(&clipboard, NOT_FILES);
}

#[test]
fn a_path_that_is_not_absolute_is_refused() {
    let clipboard = Fake::default();
    clipboard.copy_files(&[PathBuf::from("host/share/a.txt")]);

    refused(&clipboard, NOT_FILES);
}

#[test]
fn a_whole_disk_is_refused() {
    let temp = std::env::temp_dir();
    let root = temp.ancestors().last().expect("a root").to_owned();
    let clipboard = Fake::default();
    clipboard.copy_files(&[root]);

    refused(&clipboard, "A whole disk cannot be sent. Copy what is in it instead.");
}

#[test]
fn files_from_more_than_sixteen_folders_are_refused() {
    let area = tempfile::tempdir().expect("folder");
    let mut paths = Vec::new();
    for number in 0..17 {
        let folder = area.path().join(format!("f{number}"));
        std::fs::create_dir_all(&folder).expect("folder");
        std::fs::write(folder.join("a.txt"), b"a").expect("file");
        paths.push(folder.join("a.txt"));
    }
    let clipboard = Fake::default();
    clipboard.copy_files(&paths);

    refused(&clipboard, "Files from more than 16 folders cannot be sent at once.");
}

#[test]
fn files_from_sixteen_folders_are_sent() {
    let (ops, _unused, events) = running();
    let rig = Rig::new();
    let area = tempfile::tempdir().expect("folder");
    let mut paths = Vec::new();
    for number in 0..16 {
        let folder = area.path().join(format!("f{number}"));
        std::fs::create_dir_all(&folder).expect("folder");
        std::fs::write(folder.join(format!("{number}.txt")), b"a").expect("file");
        paths.push(folder.join(format!("{number}.txt")));
    }
    let clipboard = Fake::default();
    clipboard.copy_files(&paths);

    let answer = sent(&rig, &clipboard, &ops).expect("sent");

    assert_eq!(answer, ClipSendOutcome::Files { items: 16 });
    wait_for_ends(&events, 16);
    assert_eq!(names_in(&inbox(&rig)).len(), 16);
}

#[test]
fn files_that_were_there_a_moment_ago_and_are_not_any_more_are_told_to_be_tried_again() {
    let (ops, _unused, _events) = running();
    let rig = Rig::new();
    let clipboard = Fake::default();
    // Files are on it when it is read for content, but there were none to list (it was copied in between).
    clipboard.state().files = true;

    let error = sent(&rig, &clipboard, &ops).expect_err("refused");

    assert_eq!(said(&error), "The clipboard changed while it was read. Try again.");
    assert_eq!(error.code(), IpcErrorCode::Busy);
}

#[test]
fn a_device_that_is_not_paired_is_not_found_before_the_clipboard_is_read() {
    let (ops, _unused, _events) = running();
    let rig = Rig::new();
    let source = folder_of(&["a.txt"]);
    let clipboard = copied(source.path(), &["a.txt"]);
    let stranger = "5866666666666666666666666666666666666666666666666666666666666666";

    let error = block_on(send(
        rig.app.clone(),
        clipboard.thread(),
        stranger.parse().expect("a node id"),
        &ops,
        &rig.remotes,
    ))
    .expect_err("refused");

    assert_eq!(error.code(), IpcErrorCode::NotFound);
    assert_eq!(clipboard.state().takes, 0, "the clipboard was not read");
}

#[test]
fn a_device_that_does_not_have_this_computer_paired_any_more_is_told_so_and_nothing_is_queued() {
    let (ops, _unused, events) = running();
    let rig = Rig::new();
    rig.peer.unpair(&rig.app_id()).expect("unpaired");
    let source = folder_of(&["a.txt"]);

    let error = sent(&rig, &copied(source.path(), &["a.txt"]), &ops).expect_err("refused");

    assert_eq!(said(&error), format!("{PEER_NAME} does not let this computer in"));
    assert_eq!(added(&events), 0);
}

const WHOLE_DISK: &str = "A whole disk cannot be sent. Copy what is in it instead.";

#[test]
fn a_path_that_ends_in_two_dots_is_refused() {
    let source = folder_of(&["a.txt"]);
    let clipboard = Fake::default();
    clipboard.copy_files(&[source.path().join("..")]);

    refused(&clipboard, WHOLE_DISK);
}

#[cfg(unix)]
#[test]
fn a_link_on_the_clipboard_is_not_followed_and_nothing_of_where_it_points_is_sent() {
    let (ops, _unused, events) = running();
    let rig = Rig::new();
    let source = folder_of(&[]);
    let outside = folder_of(&["secret.txt"]);
    std::os::unix::fs::symlink(outside.path().join("secret.txt"), source.path().join("link.txt")).expect("a link");

    let answer = sent(&rig, &copied(source.path(), &["link.txt"]), &ops).expect("sent");

    assert_eq!(answer, ClipSendOutcome::Files { items: 1 });
    assert_eq!(wait_for_ends(&events, 1), [Outcome::Done]);
    assert_eq!(names_in(&inbox(&rig)), Vec::<String>::new(), "the link was skipped");
    assert_eq!(names_in(outside.path()), ["secret.txt"]);
}

/// The paths `/d0/f`, `/d1/f` and so on, one folder each, and `count` of them.
#[cfg(unix)]
fn in_many_folders(count: usize) -> Vec<PathBuf> {
    (0..count)
        .map(|number| PathBuf::from(format!("/d{number}/f")))
        .collect()
}

#[cfg(unix)]
#[test]
fn a_huge_list_is_looked_at_whole_and_a_bad_path_at_its_end_is_still_found() {
    let mut paths = in_many_folders(200_000);
    paths.push(PathBuf::from("relative/f"));
    let list = FileList { paths, elsewhere: 0 };

    let error = group(&list).expect_err("refused");

    assert_eq!(said(&error), NOT_FILES);
}

#[cfg(unix)]
#[test]
fn a_huge_list_over_many_folders_is_refused_as_too_many_folders() {
    let list = FileList {
        paths: in_many_folders(200_000),
        elsewhere: 0,
    };

    let error = group(&list).expect_err("refused");

    assert_eq!(said(&error), "Files from more than 16 folders cannot be sent at once.");
}

/// What `Old` answers to a question about its files: it is asked none in these tests.
fn nothing<T>() -> io::Result<T> {
    Err(io::ErrorKind::Unsupported.into())
}

/// A device of a Pairpane from before, as its files are seen: it takes no changes, and nothing is read from it here.
struct Old;

impl RemoteFs for Old {
    fn site(&self) -> SiteId {
        SiteId(1)
    }

    fn label(&self) -> &str {
        "old"
    }

    fn refuses_changes(&self) -> Option<&'static str> {
        Some("update Pairpane on that device to change its files")
    }

    fn read_dir(&self, _dir: &RemotePath, _cancel: &AtomicBool) -> io::Result<Vec<RemoteEntry>> {
        nothing()
    }

    fn stat(&self, _path: &RemotePath) -> io::Result<Option<RemoteMeta>> {
        nothing()
    }

    fn read_link(&self, _path: &RemotePath) -> io::Result<String> {
        nothing()
    }
}

#[test]
fn a_device_that_takes_no_changes_is_told_to_update_to_be_sent_files_and_nothing_is_queued() {
    let (ops, _unused, events) = running();
    let source = folder_of(&["a.txt"]);
    let path = source.path().to_string_lossy().into_owned();
    let uploads = Uploads::check("/Inbox", vec![(path, vec!["a.txt".to_owned()])]).expect("checked");

    let error = queue_files(&ops, Arc::new(Old), "Laptop", uploads).expect_err("refused");

    assert_eq!(said(&error), "Update Pairpane on Laptop to send it files.");
    assert_eq!(error.code(), IpcErrorCode::Unsupported);
    assert_eq!(added(&events), 0);
}
