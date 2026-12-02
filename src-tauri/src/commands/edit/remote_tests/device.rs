//! Tests of `remote_edit_open` and `remote_edit_save` on the folders of a paired device (see `devices/fixtures.rs`): a file of
//! a folder the device lets this computer change is saved, one of a read-only folder is not.

use std::fs;

use pairpane_core::model::{EditOpened, EditSaved, IpcErrorCode, SiteId};
use tauri::async_runtime::block_on;

use super::super::remote::ServerEditor;
use super::super::tests::options;
use crate::commands::devices::fixtures::Rig;
use crate::error::CommandResult;

/// The rig with `Photos` shared (`writable` or not), a site connected to the device, and `a.txt` opened in the editor; and
/// the revision that open gave.
fn opened(writable: bool) -> (Rig, SiteId, ServerEditor, String) {
    let rig = Rig::new();
    if writable {
        rig.peer_shares_photos_writable();
    } else {
        rig.peer_shares_photos();
    }
    let site = rig.site();
    let editor = ServerEditor::default();

    let opened = block_on(editor.open(
        &rig.remotes,
        (site, "/Photos".to_owned(), "a.txt".to_owned()),
        None,
        8 * 1024 * 1024,
    ))
    .expect("opened");
    let EditOpened::Text { document } = opened else {
        panic!("not text: {opened:?}");
    };

    (rig, site, editor, document.revision)
}

/// `remote_edit_save` of "new\n" over `Photos/a.txt`.
fn save(rig: &Rig, (site, editor, revision): (SiteId, &ServerEditor, &str)) -> CommandResult<EditSaved> {
    block_on(editor.save(
        &rig.remotes,
        (site, "/Photos".to_owned(), "a.txt".to_owned()),
        "new\n".to_owned(),
        options(revision),
    ))
}

#[test]
fn the_editor_saves_into_a_writable_folder() {
    let (rig, site, editor, revision) = opened(true);

    let saved = save(&rig, (site, &editor, &revision)).expect("saved");

    assert!(matches!(saved, EditSaved::Saved { size: 4, .. }), "{saved:?}");
    assert_eq!(fs::read(rig.photos.join("a.txt")).expect("file"), b"new\n");
    let left: Vec<_> = fs::read_dir(&rig.photos)
        .expect("folder")
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(left, ["a.txt"], "no temporary file is left");
}

#[test]
fn the_editor_cannot_save_into_a_read_only_folder_and_the_file_stays() {
    let (rig, site, editor, revision) = opened(false);

    let error = save(&rig, (site, &editor, &revision)).expect_err("refused");

    assert_eq!(error.code(), IpcErrorCode::Io);
    let message = serde_json::to_value(&error).expect("json")["message"]
        .as_str()
        .expect("a text")
        .to_owned();
    assert!(message.contains("does not allow"), "{message}");
    assert_eq!(
        fs::read(rig.photos.join("a.txt")).expect("file"),
        b"hello from the device\n"
    );
}
