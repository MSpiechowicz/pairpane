//! Tests of `remote_edit_open` and `remote_edit_save`: a file of a server in this process opened and saved through the
//! commands, what is refused before a thread or the server is asked, what is told when the file changed, is gone, is not the
//! one that was opened or is not a regular file, and that no text sent to the page names the server or where it keeps its
//! files.

use std::fs;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use pairpane_core::model::{EditDocument, EditOpened, EditSaveOptions, EditSaved, IpcErrorCode, LineEnding, SiteId};
use tauri::async_runtime::block_on;

use super::remote::ServerEditor;
use super::tests::{code, options};
use crate::commands::remote::Remotes;
use crate::commands::remote::fixtures::{BAD_FOLDERS, Fixture, bad_names, said, served, without_pool};
use crate::commands::testing::wait_until;
use crate::error::CommandResult;

mod places;

/// `remote_edit_open` as the page calls it, for files of at most `most` bytes.
fn open_within(
    editor: &ServerEditor,
    (remotes, site): (&Remotes, SiteId),
    (dir, name): (&str, &str),
    most: u64,
) -> CommandResult<EditOpened> {
    block_on(editor.open(remotes, (site, dir.to_owned(), name.to_owned()), None, most))
}

fn open(editor: &ServerEditor, fixture: &Fixture, site: SiteId, name: &str) -> CommandResult<EditOpened> {
    open_within(editor, (&fixture.remotes, site), ("/data", name), 8 * 1024 * 1024)
}

fn document(editor: &ServerEditor, fixture: &Fixture, site: SiteId, name: &str) -> EditDocument {
    match open(editor, fixture, site, name).expect("opened") {
        EditOpened::Text { document } => document,
        other => panic!("not text: {other:?}"),
    }
}

/// `remote_edit_save` as the page calls it.
fn save(
    editor: &ServerEditor,
    fixture: &Fixture,
    (site, dir, name): (SiteId, &str, &str),
    (text, options): (&str, EditSaveOptions),
) -> CommandResult<EditSaved> {
    block_on(editor.save(
        &fixture.remotes,
        (site, dir.to_owned(), name.to_owned()),
        text.to_owned(),
        options,
    ))
}

fn save_in_data(
    editor: &ServerEditor,
    fixture: &Fixture,
    site: SiteId,
    name: &str,
    options: EditSaveOptions,
) -> CommandResult<EditSaved> {
    save(editor, fixture, (site, "/data", name), ("changed\n", options))
}

fn on_server(fixture: &Fixture, name: &str) -> PathBuf {
    fixture.server.root.path().join("data").join(name)
}

/// Waits until the folder `data` of the server holds no temporary file of a save (a discarded one goes in the background).
fn wait_for_no_temporary_file(fixture: &Fixture) {
    let folder = fixture.server.root.path().join("data");

    wait_until("the temporary files to be gone", || {
        fs::read_dir(&folder)
            .expect("the folder")
            .flatten()
            .all(|entry| !entry.file_name().to_string_lossy().starts_with(".pairpane-"))
    });
}

#[test]
fn a_file_is_opened_and_saved_back_with_its_mode_and_the_new_time_and_the_revision_it_gives_is_current() {
    let (fixture, site) = served("a.txt", b"one\r\ntwo\r\n");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        fs::set_permissions(on_server(&fixture, "a.txt"), fs::Permissions::from_mode(0o640)).expect("mode");
    }
    let editor = ServerEditor::default();

    let opened = document(&editor, &fixture, site, "a.txt");
    assert_eq!(opened.text, "one\ntwo\n");
    assert_eq!(opened.line_ending, LineEnding::Crlf);
    assert!(!opened.read_only);
    assert!(opened.revision.starts_with("server-"), "{}", opened.revision);

    let chosen = EditSaveOptions {
        line_ending: LineEnding::Crlf,
        ..options(&opened.revision)
    };
    let saved = save(
        &editor,
        &fixture,
        (site, "/data", "a.txt"),
        ("one\ntwo\nthree\n", chosen),
    )
    .expect("saved");

    let EditSaved::Saved { size, revision, note } = saved else {
        panic!("not saved: {saved:?}");
    };
    assert_eq!((size, note), (17, None));
    assert_eq!(
        fs::read(on_server(&fixture, "a.txt")).expect("read"),
        b"one\r\ntwo\r\nthree\r\n"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let mode = fs::metadata(on_server(&fixture, "a.txt"))
            .expect("meta")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o640, "the mode is kept");
    }
    let modified = fs::metadata(on_server(&fixture, "a.txt"))
        .expect("meta")
        .modified()
        .expect("time");
    let age = SystemTime::now().duration_since(modified).unwrap_or_default();
    assert!(
        age < Duration::from_secs(120),
        "the time of the save, not of the old file: {age:?}"
    );

    // What the save gave is what a read says now, so a second save needs no question.
    assert_eq!(document(&editor, &fixture, site, "a.txt").revision, revision);
    let again = save_in_data(&editor, &fixture, site, "a.txt", options(&revision)).expect("saved again");
    assert!(matches!(again, EditSaved::Saved { .. }), "{again:?}");
    assert_eq!(fs::read(on_server(&fixture, "a.txt")).expect("read"), b"changed\n");
    wait_for_no_temporary_file(&fixture);
}

#[test]
fn a_file_that_changed_is_told_and_not_written_and_one_that_is_gone_is_made_again_only_when_forced() {
    let (fixture, site) = served("a.txt", b"one");
    let editor = ServerEditor::default();
    let revision = document(&editor, &fixture, site, "a.txt").revision;

    fs::write(on_server(&fixture, "a.txt"), "changed elsewhere").expect("write");
    let changed = save_in_data(&editor, &fixture, site, "a.txt", options(&revision)).expect("answer");
    assert_eq!(changed, EditSaved::Changed { gone: false });
    assert_eq!(
        fs::read(on_server(&fixture, "a.txt")).expect("read"),
        b"changed elsewhere"
    );

    fs::remove_file(on_server(&fixture, "a.txt")).expect("removed");
    let gone = save_in_data(&editor, &fixture, site, "a.txt", options(&revision)).expect("answer");
    assert_eq!(gone, EditSaved::Changed { gone: true });
    assert!(!on_server(&fixture, "a.txt").exists());

    let forced = EditSaveOptions {
        force: true,
        ..options(&revision)
    };
    let made = save_in_data(&editor, &fixture, site, "a.txt", forced).expect("made again");
    assert!(matches!(made, EditSaved::Saved { .. }), "{made:?}");
    assert_eq!(fs::read(on_server(&fixture, "a.txt")).expect("read"), b"changed\n");
    wait_for_no_temporary_file(&fixture);
}

#[test]
fn a_file_bigger_than_the_editor_takes_and_one_that_is_not_text_are_told_and_cannot_be_saved() {
    let (fixture, site) = served("big.txt", b"12345");
    fixture.server.put("data/bin.dat", b"a\0b\0c\0\0\0");
    let editor = ServerEditor::default();

    let big = open_within(&editor, (&fixture.remotes, site), ("/data", "big.txt"), 4).expect("answer");
    assert_eq!(big, EditOpened::TooLarge { size: 5 });
    let fits = open_within(&editor, (&fixture.remotes, site), ("/data", "big.txt"), 5).expect("answer");
    assert!(matches!(fits, EditOpened::Text { .. }), "{fits:?}");

    let binary = open(&editor, &fixture, site, "bin.dat").expect("answer");
    assert_eq!(binary, EditOpened::Binary);

    let other = ServerEditor::default();
    open_within(&other, (&fixture.remotes, site), ("/data", "big.txt"), 4).expect("answer");
    for name in ["bin.dat", "big.txt"] {
        let error = save_in_data(&other, &fixture, site, name, options("")).expect_err("not opened");

        assert_eq!(error.code(), IpcErrorCode::Forbidden, "{name}");
    }
    assert_eq!(fs::read(on_server(&fixture, "big.txt")).expect("read"), b"12345");
}

#[test]
fn only_a_file_opened_as_text_in_this_run_is_saved_and_nothing_is_asked_of_the_server_for_another() {
    let (fixture, site) = served("a.txt", b"one");
    fixture.server.put("data/b.txt", b"two");
    let editor = ServerEditor::default();
    let revision = document(&editor, &fixture, site, "a.txt").revision;

    // Another file, the same file on a site that is gone and the same name in another folder: none was opened. The site that
    // is not connected is not asked about either, so the refusal is the registry's.
    let cases = [
        (site, "/data", "b.txt"),
        (SiteId(9), "/data", "a.txt"),
        (site, "/other", "a.txt"),
    ];
    for (site, dir, name) in cases {
        let result = save(&editor, &fixture, (site, dir, name), ("x", options(&revision)));

        assert_eq!(code(result), IpcErrorCode::Forbidden, "{site:?} {dir} {name}");
    }

    assert_eq!(fs::read(on_server(&fixture, "a.txt")).expect("read"), b"one");
    assert_eq!(fs::read(on_server(&fixture, "b.txt")).expect("read"), b"two");
    assert_eq!(
        fs::read_dir(on_server(&fixture, "")).expect("folder").count(),
        2,
        "nothing was made"
    );
}

#[test]
fn a_request_that_fails_its_check_is_refused_before_a_thread_or_the_server_is_asked() {
    let fixture = Fixture::new();
    let editor = ServerEditor::default();
    // A site that is not connected and every place of both caps taken: a refusal is neither busy nor unreachable.
    let site = SiteId(9);
    let _reads = [
        fixture.remotes.begin_read(site).expect("first"),
        fixture.remotes.begin_read(site).expect("second"),
    ];
    let _changes = [
        fixture.remotes.begin_change().expect("first"),
        fixture.remotes.begin_change().expect("second"),
    ];
    let unknown = EditSaveOptions {
        encoding: "klingon".to_owned(),
        ..options("")
    };

    for dir in BAD_FOLDERS {
        let opened = open_within(&editor, (&fixture.remotes, site), (dir, "a.txt"), 10).expect_err("refused");
        let saved = save(&editor, &fixture, (site, dir, "a.txt"), ("x", options(""))).expect_err("refused");

        assert_eq!(
            (opened.code(), saved.code()),
            (IpcErrorCode::InvalidInput, IpcErrorCode::InvalidInput),
            "{dir:?}"
        );
    }
    // Every name a server may not hold, and one that a server on Windows may read as another file (a short name).
    for name in bad_names() {
        let opened = open_within(&editor, (&fixture.remotes, site), ("/data", &name), 10).expect_err("refused");
        let saved = save(&editor, &fixture, (site, "/data", &name), ("x", options(""))).expect_err("refused");

        assert_eq!(opened.code(), IpcErrorCode::InvalidInput, "{name:?}");
        assert_eq!(saved.code(), IpcErrorCode::InvalidInput, "{name:?}");
        said(&opened, &fixture);
        said(&saved, &fixture);
    }

    let by_encoding = block_on(editor.open(
        &fixture.remotes,
        (site, "/data".to_owned(), "a.txt".to_owned()),
        Some("klingon".to_owned()),
        10,
    ));
    assert_eq!(code(by_encoding), IpcErrorCode::InvalidInput);
    let saved = save(&editor, &fixture, (site, "/data", "a.txt"), ("x", unknown));
    assert_eq!(code(saved), IpcErrorCode::InvalidInput);
}

#[test]
fn a_site_that_is_not_connected_a_pool_that_is_not_there_and_a_full_cap_are_fixed_errors() {
    let (fixture, site) = served("a.txt", b"one");
    let editor = ServerEditor::default();
    let revision = document(&editor, &fixture, site, "a.txt").revision;

    // A read does not use the places of a save, nor the other way round.
    let reads = [
        fixture.remotes.begin_read(site).expect("first"),
        fixture.remotes.begin_read(site).expect("second"),
    ];
    assert_eq!(code(open(&editor, &fixture, site, "a.txt")), IpcErrorCode::Busy);
    let saved = save_in_data(&editor, &fixture, site, "a.txt", options(&revision)).expect("a place of its own");
    assert!(matches!(saved, EditSaved::Saved { .. }), "{saved:?}");
    drop(reads);

    let revision = document(&editor, &fixture, site, "a.txt").revision;
    let changes = [
        fixture.remotes.begin_change().expect("first"),
        fixture.remotes.begin_change().expect("second"),
    ];
    assert_eq!(
        code(save_in_data(&editor, &fixture, site, "a.txt", options(&revision))),
        IpcErrorCode::Busy
    );
    document(&editor, &fixture, site, "a.txt");
    drop(changes);

    block_on(fixture.remotes.disconnect(site)).expect("closed");
    let opened = open(&editor, &fixture, site, "a.txt").expect_err("gone");
    let saved = save_in_data(&editor, &fixture, site, "a.txt", options(&revision)).expect_err("gone");
    for error in [opened, saved] {
        assert_eq!(error.code(), IpcErrorCode::Io);
        assert!(said(&error, &fixture).contains("Cannot reach this server"));
    }

    let none = without_pool();
    let error = open_within(&editor, (&none, SiteId(9)), ("/data", "a.txt"), 10).expect_err("no pool");
    assert_eq!(error.code(), IpcErrorCode::Unsupported);
}

#[test]
fn what_the_page_is_told_of_a_file_that_cannot_be_opened_holds_no_path_or_server() {
    let fixture = Fixture::new();
    fixture.server.put("data/folder/inside.txt", b"x");
    #[cfg(unix)]
    {
        fixture.server.put("data/target.txt", b"target");
        std::os::unix::fs::symlink("target.txt", on_server(&fixture, "link.txt")).expect("link");
    }
    let site = fixture.site();
    let editor = ServerEditor::default();

    let mut cases = vec![
        (
            "folder",
            IpcErrorCode::InvalidInput,
            "this is a folder on the server: only regular files are opened",
        ),
        (
            "missing.txt",
            IpcErrorCode::NotFound,
            "This file or its folder no longer exists on the server.",
        ),
    ];
    #[cfg(unix)]
    cases.push((
        "link.txt",
        IpcErrorCode::InvalidInput,
        "this is a link on the server: only regular files are opened",
    ));
    for (name, kind, text) in cases {
        let error = open(&editor, &fixture, site, name).expect_err(name);

        assert_eq!(error.code(), kind, "{name}");
        assert!(said(&error, &fixture).contains(text), "{name}");
    }
    let nowhere = open_within(&editor, (&fixture.remotes, site), ("/nowhere", "a.txt"), 10).expect_err("no folder");
    assert_eq!(nowhere.code(), IpcErrorCode::NotFound);
    said(&nowhere, &fixture);
}

#[cfg(unix)]
#[test]
fn a_file_the_server_does_not_let_its_owner_write_opens_read_only_and_cannot_be_saved() {
    use std::os::unix::fs::PermissionsExt;

    let (fixture, site) = served("a.txt", b"one");
    fs::set_permissions(on_server(&fixture, "a.txt"), fs::Permissions::from_mode(0o444)).expect("mode");
    let editor = ServerEditor::default();

    let opened = document(&editor, &fixture, site, "a.txt");

    assert!(opened.read_only);
    let error = save_in_data(&editor, &fixture, site, "a.txt", options(&opened.revision)).expect_err("not saved");
    assert_eq!(error.code(), IpcErrorCode::Forbidden);
    assert_eq!(fs::read(on_server(&fixture, "a.txt")).expect("read"), b"one");
}

#[cfg(unix)]
#[test]
fn a_folder_that_is_not_the_one_the_file_was_opened_from_is_not_saved_into_even_when_forced() {
    let (fixture, site) = served("a.txt", b"one");
    fixture.server.put("other/a.txt", b"not mine");
    let editor = ServerEditor::default();
    let revision = document(&editor, &fixture, site, "a.txt").revision;
    let root = fixture.server.root.path();
    // The folder is put away and a link to another folder takes its name: `/data` is somewhere else now.
    fs::rename(root.join("data"), root.join("data-away")).expect("put away");
    std::os::unix::fs::symlink("other", root.join("data")).expect("link");

    for force in [false, true] {
        let forced = EditSaveOptions {
            force,
            ..options(&revision)
        };
        let error = save_in_data(&editor, &fixture, site, "a.txt", forced).expect_err("refused");

        assert_eq!(error.code(), IpcErrorCode::Io, "{force}");
        assert!(
            said(&error, &fixture).contains("The folder on the server is not the one the file was opened from"),
            "{force}"
        );
    }
    assert_eq!(fs::read(root.join("other/a.txt")).expect("read"), b"not mine");
    assert_eq!(fs::read(root.join("data-away/a.txt")).expect("read"), b"one");
    assert_eq!(
        fs::read_dir(root.join("other")).expect("folder").count(),
        1,
        "nothing was made there"
    );
}

#[cfg(unix)]
#[test]
fn a_link_or_a_folder_at_the_name_is_refused_even_when_forced_and_nothing_is_made() {
    let (fixture, site) = served("a.txt", b"one");
    fixture.server.put("data/target.txt", b"target");
    let editor = ServerEditor::default();
    let revision = document(&editor, &fixture, site, "a.txt").revision;
    fs::remove_file(on_server(&fixture, "a.txt")).expect("removed");
    std::os::unix::fs::symlink("target.txt", on_server(&fixture, "a.txt")).expect("link");
    let forced = EditSaveOptions {
        force: true,
        ..options(&revision)
    };

    let error = save_in_data(&editor, &fixture, site, "a.txt", forced.clone()).expect_err("a link");
    assert_eq!(error.code(), IpcErrorCode::InvalidInput);
    assert!(said(&error, &fixture).contains("this is a link on the server: only regular files are saved"));

    fs::remove_file(on_server(&fixture, "a.txt")).expect("removed");
    fs::create_dir(on_server(&fixture, "a.txt")).expect("a folder");
    let error = save_in_data(&editor, &fixture, site, "a.txt", forced).expect_err("a folder");
    assert!(said(&error, &fixture).contains("this is a folder on the server: only regular files are saved"));

    assert_eq!(fs::read(on_server(&fixture, "target.txt")).expect("read"), b"target");
    wait_for_no_temporary_file(&fixture);
    let names: Vec<_> = fs::read_dir(on_server(&fixture, ""))
        .expect("folder")
        .flatten()
        .collect();
    assert_eq!(names.len(), 2, "only the folder and the target: {names:?}");
}
