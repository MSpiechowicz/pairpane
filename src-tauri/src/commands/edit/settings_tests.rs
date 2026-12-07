//! Tests of `settings_file` and of saving the settings file from the built-in editor: the file is made with the
//! defaults and its path is given for `edit_open`, and a save into it goes through only as valid UTF-8 settings.

use std::fs;
use std::path::Path;

use pairpane_core::model::{EditSaveOptions, EditSaved, IpcErrorCode};
use pairpane_core::settings::SETTINGS_FILE;
use tauri::async_runtime::block_on;

use super::Editor;
use super::tests::{code_and_message, editor_in, open_text, options};

#[test]
fn the_settings_file_is_made_with_the_defaults_and_its_path_given_for_the_builtin_editor() {
    let config = tempfile::tempdir().expect("folder");
    let editor = editor_in(config.path().join("pairpane").as_path());

    let path = block_on(editor.settings_path()).expect("a path").expect("some");
    let file = config.path().join("pairpane").join(SETTINGS_FILE);
    assert_eq!(Path::new(&path), file.as_path());
    // Made with the defaults, and valid.
    assert_eq!(pairpane_core::settings::load(&file).expect("valid").editor(), None);

    // A file that is there is left alone.
    fs::write(&file, r#"{"editor":{"program":"vim"}}"#).expect("write");
    assert_eq!(block_on(editor.settings_path()).expect("a path"), Some(path));
    assert_eq!(
        fs::read_to_string(&file).expect("read"),
        r#"{"editor":{"program":"vim"}}"#
    );

    // Without a config folder there is no path.
    assert_eq!(block_on(Editor::new(None).settings_path()).expect("ok"), None);
}

/// An editor whose settings file is made with the defaults, with its folder (kept for the assertions), the folder's
/// path and the opened file's revision.
fn settings_editor_ready() -> (tempfile::TempDir, Editor, String, String) {
    let config = tempfile::tempdir().expect("folder");
    let editor = editor_in(config.path());
    let path = config.path().to_string_lossy().into_owned();
    block_on(editor.settings_path()).expect("a path");
    let revision = open_text(&editor, &path, SETTINGS_FILE).revision;

    (config, editor, path, revision)
}

#[test]
fn the_settings_file_is_saved_from_the_builtin_editor_when_the_text_is_valid_utf8_settings() {
    let (config, editor, path, revision) = settings_editor_ready();

    let changed = r#"{"version":2,"editor":{"program":"code","args":["--wait","{file}"]}}"#;
    let saved = block_on(editor.save(path, SETTINGS_FILE.to_owned(), changed.to_owned(), options(&revision)));
    let saved_ok = matches!(saved, Ok(EditSaved::Saved { .. }));
    assert!(saved_ok, "{saved:?}");
    assert_eq!(
        fs::read(config.path().join(SETTINGS_FILE)).expect("read"),
        changed.as_bytes()
    );
    assert_eq!(
        pairpane_core::settings::load(&config.path().join(SETTINGS_FILE))
            .expect("valid")
            .editor()
            .map(|editor| editor.program.as_str()),
        Some("code")
    );
}

#[test]
fn a_settings_save_that_is_not_valid_settings_or_not_utf8_is_refused_and_the_file_stays() {
    let (config, editor, path, revision) = settings_editor_ready();
    let original = fs::read(config.path().join(SETTINGS_FILE)).expect("read");

    // Saves `text` over the settings file in `encoding`, and gives back what the page is told.
    let refused_save = |text: &str, encoding: &str| {
        let opts = EditSaveOptions {
            encoding: encoding.to_owned(),
            ..options(&revision)
        };
        code_and_message(block_on(editor.save(
            path.clone(),
            SETTINGS_FILE.to_owned(),
            text.to_owned(),
            opts,
        )))
    };

    assert_eq!(
        refused_save("not json", "UTF-8"),
        (IpcErrorCode::InvalidInput, "the settings file is not valid".to_owned())
    );
    assert_eq!(
        refused_save(
            r#"{"version":2,"open":[{"types":["json"],"program":"xdg-open"}]}"#,
            "UTF-8"
        ),
        (
            IpcErrorCode::InvalidInput,
            "an open rule cannot name the system's opener: it would open any file, and could run one".to_owned()
        )
    );
    assert_eq!(
        refused_save("{}", "UTF-16LE"),
        (
            IpcErrorCode::InvalidInput,
            "the settings file is saved as UTF-8".to_owned()
        )
    );

    assert_eq!(fs::read(config.path().join(SETTINGS_FILE)).expect("read"), original);
}
