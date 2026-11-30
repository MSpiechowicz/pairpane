//! What a file opened again and the places for reading do to a save: an open that ends read-only, not as text, in an error or
//! with a folder that is not where it was takes back what an earlier open allowed, and a server that holds its places for
//! reading holds only its own.

use std::fs;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use pairpane_core::model::{EditOpened, EditSaveOptions, IpcErrorCode, SiteId};
use pairpane_core::vfs::{RemoteEntry, RemoteFs, RemoteMeta, RemotePath, RemoteReader};
use tauri::async_runtime::block_on;

use super::super::opened::Opened;
use super::super::remote::{ServerEditor, place_of, read_text};
use super::super::tests::{code, options};
use super::{document, on_server, open, save_in_data};
use crate::commands::remote::fixtures::served;

#[test]
fn the_places_for_reading_are_a_servers_own_so_a_server_that_holds_both_blocks_only_itself() {
    let (fixture, site) = served("a.txt", b"one");
    let editor = ServerEditor::default();
    let elsewhere = SiteId(site.0 + 1000);

    // Both places of another server are held: this server reads as it did.
    let held = [
        fixture.remotes.begin_read(elsewhere).expect("first"),
        fixture.remotes.begin_read(elsewhere).expect("second"),
    ];
    assert_eq!(
        code(fixture.remotes.begin_read(elsewhere)),
        IpcErrorCode::Busy,
        "a third read of that server is busy"
    );
    document(&editor, &fixture, site, "a.txt");

    // Both places of this one are held: a third open is busy, and the other server's places are not touched.
    let own = [
        fixture.remotes.begin_read(site).expect("first"),
        fixture.remotes.begin_read(site).expect("second"),
    ];
    assert_eq!(code(open(&editor, &fixture, site, "a.txt")), IpcErrorCode::Busy);
    drop(held);
    fixture
        .remotes
        .begin_read(elsewhere)
        .expect("a place of the other server");
    assert_eq!(code(open(&editor, &fixture, site, "a.txt")), IpcErrorCode::Busy);

    drop(own);
    document(&editor, &fixture, site, "a.txt");
}

#[cfg(unix)]
#[test]
fn a_file_opened_again_as_read_only_or_as_not_text_is_not_saved_by_what_an_earlier_open_allowed() {
    use std::os::unix::fs::PermissionsExt;

    let (fixture, site) = served("a.txt", b"one");
    fixture.server.put("data/b.txt", b"two");
    let editor = ServerEditor::default();

    for name in ["a.txt", "b.txt"] {
        let revision = document(&editor, &fixture, site, name).revision;
        assert!(
            save_in_data(&editor, &fixture, site, name, options(&revision)).is_ok(),
            "{name}: opened as text, it is saved"
        );
    }

    // Read-only on the server now, and a file that holds a NUL byte: opened again, neither is saved.
    fs::set_permissions(on_server(&fixture, "a.txt"), fs::Permissions::from_mode(0o444)).expect("mode");
    fs::write(on_server(&fixture, "b.txt"), b"two\0").expect("binary");
    assert!(document(&editor, &fixture, site, "a.txt").read_only);
    assert!(matches!(open(&editor, &fixture, site, "b.txt"), Ok(EditOpened::Binary)));

    for name in ["a.txt", "b.txt"] {
        let forced = EditSaveOptions {
            force: true,
            ..options("")
        };
        let error = save_in_data(&editor, &fixture, site, name, forced).expect_err("not saved");

        assert_eq!(error.code(), IpcErrorCode::Forbidden, "{name}");
    }
    assert_eq!(fs::read(on_server(&fixture, "a.txt")).expect("read"), b"changed\n");
}

/// A server that says the folder is `/elsewhere` every time but the first it is asked, as when the folder is swapped for a link
/// to another folder while a file is read.
struct Swapped {
    inner: Arc<dyn RemoteFs>,
    asked: AtomicUsize,
}

impl RemoteFs for Swapped {
    fn site(&self) -> SiteId {
        self.inner.site()
    }

    fn label(&self) -> &str {
        self.inner.label()
    }

    // Reading a file asks none of these.
    fn read_dir(&self, _dir: &RemotePath, _cancel: &AtomicBool) -> io::Result<Vec<RemoteEntry>> {
        Err(io::ErrorKind::Unsupported.into())
    }

    fn stat(&self, _path: &RemotePath) -> io::Result<Option<RemoteMeta>> {
        Err(io::ErrorKind::Unsupported.into())
    }

    fn read_link(&self, _path: &RemotePath) -> io::Result<String> {
        Err(io::ErrorKind::Unsupported.into())
    }

    fn lstat(&self, path: &RemotePath) -> io::Result<Option<RemoteMeta>> {
        self.inner.lstat(path)
    }

    fn open_read(&self, path: &RemotePath) -> io::Result<Box<dyn RemoteReader>> {
        self.inner.open_read(path)
    }

    fn realpath(&self, path: &RemotePath) -> io::Result<RemotePath> {
        if self.asked.fetch_add(1, Ordering::SeqCst) == 0 {
            self.inner.realpath(path)
        } else {
            RemotePath::new("/elsewhere")
        }
    }
}

#[test]
fn a_folder_that_is_not_where_it_was_when_the_read_is_done_opens_read_only_and_forgets_the_file() {
    let (fixture, site) = served("a.txt", b"one");
    let fs = block_on(fixture.remotes.fs_of(site)).expect("the server");
    let (dir, opened) = (RemotePath::new("/data").expect("path"), Opened::default());
    let place = place_of(site, &dir, "a.txt").expect("a key");
    let read = |fs: &dyn RemoteFs| read_text(fs, (site, &dir, "a.txt"), (None, 1024), &opened).expect("opened");

    // Opened as text that may be saved: remembered.
    let EditOpened::Text { document } = read(&*fs) else {
        panic!("not text")
    };
    assert!(!document.read_only);
    assert!(opened.contains(&place));

    // The folder is another one by the time the file is read: shown read-only, and what the first open allowed is gone.
    let swapped = Swapped {
        inner: fs,
        asked: AtomicUsize::new(0),
    };
    let EditOpened::Text { document } = read(&swapped) else {
        panic!("not text")
    };

    assert!(document.read_only);
    assert!(!opened.contains(&place), "a save of it is refused");
    assert_eq!(
        swapped.asked.load(Ordering::SeqCst),
        2,
        "asked before and after the read"
    );
}

#[test]
fn a_file_that_cannot_be_opened_again_is_forgotten_and_not_saved_by_an_earlier_open() {
    let (fixture, site) = served("a.txt", b"one");
    let editor = ServerEditor::default();
    document(&editor, &fixture, site, "a.txt");
    fs::remove_file(on_server(&fixture, "a.txt")).expect("gone");

    let gone = open(&editor, &fixture, site, "a.txt").expect_err("gone");
    let forced = EditSaveOptions {
        force: true,
        ..options("")
    };
    let saved = save_in_data(&editor, &fixture, site, "a.txt", forced).expect_err("not saved");

    assert_eq!(gone.code(), IpcErrorCode::NotFound);
    assert_eq!(saved.code(), IpcErrorCode::Forbidden);
    assert!(!on_server(&fixture, "a.txt").exists(), "nothing was made");
}
