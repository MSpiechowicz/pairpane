//! Tests of `archive_view_open`: an entry opened as a session that reads the right bytes and leaves nothing on the disk,
//! and what is refused.

use std::path::{Path, PathBuf};

use pairpane_core::archive::Password;
use pairpane_core::model::ViewKind;
use tauri::async_runtime::block_on;

use super::super::private_temp_tests::folders_holding;
use super::*;
use crate::commands::archives::fixtures::{
    archive_in_folder, declaring, encrypted, item, sevenz_with_encrypted_headers, tar_of, zip_of,
};

fn open_in(viewer: &Viewer, archives: &Archives, archive: &str, dir: &str, name: &str) -> CommandResult<ViewOpened> {
    block_on(viewer.open_archive_entry(archives, archive.to_owned(), dir.to_owned(), name.to_owned()))
}

#[test]
fn a_tar_entry_opens_as_a_session_that_reads_its_bytes_and_leaves_no_file() {
    let tar = tar_of(&[
        item("docs/", b""),
        item("docs/pairpane-view-test-one.txt", b"hello from the archive\n"),
    ]);
    let (_folder, archive) = archive_in_folder("pack.tar", &tar);
    let (viewer, archives) = (Viewer::default(), Archives::default());

    let opened = open_in(&viewer, &archives, &archive, "docs", "pairpane-view-test-one.txt").expect("opened");

    assert_eq!(opened.name, "pairpane-view-test-one.txt");
    assert_eq!(opened.size, 23);
    assert_eq!(opened.kind, ViewKind::Text);
    let bytes = block_on(viewer.bytes(opened.session, 0, 64)).expect("read");
    assert_eq!(bytes, b"hello from the archive\n");
    assert!(
        folders_holding("pairpane-view-test-one.txt").is_empty(),
        "nothing is left behind"
    );
}

#[test]
fn a_stored_zip_entry_opens_too() {
    let zip = zip_of(&[item("pairpane-view-test-two.txt", b"zipped")]);
    let (_folder, archive) = archive_in_folder("pack.zip", &zip);
    let (viewer, archives) = (Viewer::default(), Archives::default());

    let opened = open_in(&viewer, &archives, &archive, "", "pairpane-view-test-two.txt").expect("opened");

    assert_eq!(block_on(viewer.bytes(opened.session, 0, 16)).expect("read"), b"zipped");
    assert!(folders_holding("pairpane-view-test-two.txt").is_empty());
}

#[test]
fn an_entry_over_the_cap_is_refused_with_the_text_that_points_to_extraction() {
    let too_big = u32::try_from(MAX_VIEW_ENTRY).expect("fits in 32 bits") + 1;
    let zip = zip_of(&[declaring("pairpane-view-test-big.bin", too_big)]);
    let (_folder, archive) = archive_in_folder("pack.zip", &zip);

    let error = open_in(
        &Viewer::default(),
        &Archives::default(),
        &archive,
        "",
        "pairpane-view-test-big.bin",
    )
    .expect_err("refused");

    assert_eq!(error.code(), IpcErrorCode::InvalidInput);
    assert!(folders_holding("pairpane-view-test-big.bin").is_empty());
}

#[test]
fn a_folder_a_missing_entry_and_an_encrypted_one_without_a_password_are_refused() {
    let zip = zip_of(&[
        item("dir/inner.txt", b"x"),
        encrypted("pairpane-view-test-locked.txt", b"cipher"),
    ]);
    let (_folder, archive) = archive_in_folder("pack.zip", &zip);
    let (viewer, archives) = (Viewer::default(), Archives::default());

    let folder = open_in(&viewer, &archives, &archive, "", "dir").expect_err("a folder");
    assert_eq!(folder.code(), IpcErrorCode::InvalidInput);

    let missing = open_in(&viewer, &archives, &archive, "", "nothing.txt").expect_err("missing");
    assert_eq!(missing.code(), IpcErrorCode::NotFound);

    let locked = open_in(&viewer, &archives, &archive, "", "pairpane-view-test-locked.txt").expect_err("locked");
    assert_eq!(locked.code(), IpcErrorCode::PasswordRequired);
    assert!(folders_holding("pairpane-view-test-locked.txt").is_empty());
}

#[test]
fn names_that_are_not_plain_are_refused_before_a_thread_is_taken() {
    let (_folder, archive) = archive_in_folder("pack.tar", &tar_of(&[item("a.txt", b"x")]));
    let (viewer, archives) = (Viewer::default(), Archives::default());

    for name in ["", "..", "a/b", "x\0y"] {
        let error = open_in(&viewer, &archives, &archive, "", name).expect_err(name);
        assert_eq!(error.code(), IpcErrorCode::InvalidInput, "{name:?}");
    }
    let error = open_in(&viewer, &archives, "relative.tar", "", "a.txt").expect_err("relative");
    assert_eq!(error.code(), IpcErrorCode::InvalidInput);
}

#[test]
fn a_remembered_password_that_the_archive_turns_down_is_forgotten_so_the_page_asks_again() {
    let (_folder, archive) = archive_in_folder("locked.7z", &sevenz_with_encrypted_headers());
    let (viewer, archives) = (Viewer::default(), Archives::default());
    archives.remember(PathBuf::from(&archive), Password::new("not-the-password".to_owned()));

    let error = open_in(&viewer, &archives, &archive, "", "a.txt").expect_err("turned down");

    assert_eq!(error.code(), IpcErrorCode::PasswordRequired);
    assert!(archives.password(Path::new(&archive)).is_none());
}
