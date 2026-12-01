//! Tests of `remote_edit_open` and `remote_edit_save` against an FTP server in this process: a save needs the server to take
//! the file's permissions (`SITE CHMOD`); a server that does not leaves the old file as it was.

use std::fs;

use pairpane_core::model::{EditOpened, EditSaved, IpcErrorCode, RemoteProtocol, SiteId};
use pairpane_remote::test_server::ftp::{CertKind, FtpSettings, Tls};
use tauri::async_runtime::block_on;

use super::super::remote::ServerEditor;
use super::super::tests::options;
use crate::commands::remote::ftp_tests::{FtpFixture, PASSWORD};
use crate::commands::testing::wait_until;
use crate::error::CommandResult;

/// The refusal of a save that the server did not take the permissions of the file for.
const MODE_NOT_TAKEN: &str = "the server did not take the file's permissions, so it was not saved";

/// A plain FTP server that takes `SITE CHMOD` or not, holding `data/a.txt`, a site connected to it, and the file opened in
/// the editor; and the revision that open gave.
fn opened(chmod: bool) -> (FtpFixture, SiteId, ServerEditor, String) {
    let fixture = FtpFixture::with(
        RemoteProtocol::Ftp,
        FtpSettings {
            tls: Tls::Off,
            password: Some(PASSWORD.to_owned()),
            cert: CertKind::Trusted,
            chmod,
        },
    );
    fixture.server.put("data/a.txt", b"old\n");
    let site = fixture.site();
    let editor = ServerEditor::default();

    let opened = block_on(editor.open(
        &fixture.remotes,
        (site, "/data".to_owned(), "a.txt".to_owned()),
        None,
        8 * 1024 * 1024,
    ))
    .expect("opened");
    let EditOpened::Text { document } = opened else {
        panic!("not text: {opened:?}");
    };

    (fixture, site, editor, document.revision)
}

/// `remote_edit_save` of "new\n" over `data/a.txt`.
fn save(fixture: &FtpFixture, (site, editor, revision): (SiteId, &ServerEditor, &str)) -> CommandResult<EditSaved> {
    block_on(editor.save(
        &fixture.remotes,
        (site, "/data".to_owned(), "a.txt".to_owned()),
        "new\n".to_owned(),
        options(revision),
    ))
}

/// Unix only: the server's `SITE CHMOD` is answered `502` where its file system has no modes.
#[cfg(unix)]
#[test]
fn a_file_is_saved_on_an_ftp_server_that_takes_site_chmod() {
    let (fixture, site, editor, revision) = opened(true);

    let saved = save(&fixture, (site, &editor, &revision)).expect("saved");

    let EditSaved::Saved { size, .. } = saved else {
        panic!("not saved: {saved:?}");
    };
    assert_eq!(size, 4);
    assert_eq!(
        fs::read(fixture.server.root().join("data/a.txt")).expect("file"),
        b"new\n"
    );
    wait_for_only_the_file(&fixture);
}

#[test]
fn a_save_on_an_ftp_server_without_site_chmod_is_refused_and_the_old_file_stays() {
    let (fixture, site, editor, revision) = opened(false);

    let error = save(&fixture, (site, &editor, &revision)).expect_err("refused");

    assert_eq!(error.code(), IpcErrorCode::Unsupported);
    assert_eq!(
        serde_json::to_value(&error).expect("serializable")["message"],
        MODE_NOT_TAKEN
    );
    assert_eq!(
        fs::read(fixture.server.root().join("data/a.txt")).expect("file"),
        b"old\n"
    );
    wait_for_only_the_file(&fixture);
}

/// Waits until the folder `data` of the server holds the file and no temporary file of a save (a discarded one goes in the
/// background).
fn wait_for_only_the_file(fixture: &FtpFixture) {
    let folder = fixture.server.root().join("data");

    wait_until("the temporary files to be gone", || {
        fs::read_dir(&folder).expect("the folder").count() == 1
    });
}
