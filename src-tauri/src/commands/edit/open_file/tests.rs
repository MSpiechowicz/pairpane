//! `file_open`: which program opens a file, what is never run, and what stops a program that was not allowed.

use std::fs;
use std::path::Path;

use pairpane_core::model::{FileOpen, IpcErrorCode};
use pairpane_core::settings::SETTINGS_FILE;
use tauri::async_runtime::block_on;

use super::*;
use crate::commands::edit::launch::MAX_RUNNING;
#[cfg(unix)]
use crate::commands::edit::launch::command;
use crate::commands::edit::tests::{code, code_and_message, editor_in, fill, yes};
use crate::commands::testing::folder_with;

/// Opens `name` of the folder `path` with the settings `json`, the user allowing what is asked.
fn opened_with(json: Option<&str>, path: &str, name: &str) -> CommandResult<FileOpen> {
    opened_asking(json, path, name, yes)
}

fn opened_asking(
    json: Option<&str>,
    path: &str,
    name: &str,
    ask: impl FnOnce(String) -> bool + Send + 'static,
) -> CommandResult<FileOpen> {
    let config = tempfile::tempdir().expect("folder");
    if let Some(json) = json {
        fs::write(config.path().join(SETTINGS_FILE), json).expect("write");
    }

    block_on(editor_in(config.path()).open_file(path.to_owned(), name.to_owned(), ask))
}

/// Settings with one rule for `types` that copies the file to `copy`: it can only do that when the file came as one
/// argument, and it leaves a trace when it ran.
fn copying(types: &[&str], copy: &Path) -> String {
    serde_json::json!({
        "version": 2,
        "open": [{ "types": types, "program": "cp", "args": ["{file}", copy] }],
    })
    .to_string()
}

#[cfg(unix)]
pub(in crate::commands::edit) fn wait_for(copy: &Path, text: &[u8]) {
    use std::time::{Duration, Instant};

    let until = Instant::now() + Duration::from_secs(10);
    while fs::read(copy).ok().as_deref() != Some(text) {
        assert!(Instant::now() < until, "the program did not copy the file");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_program_or_a_script_is_not_run_even_with_a_rule_for_it_and_nothing_is_started() {
    // The file need not be there: the answer comes from the name alone.
    let (_folder, path) = folder_with(&[("run.sh", b"echo")]);
    let copies = tempfile::tempdir().expect("folder");
    let copy = copies.path().join("copy");
    let json = copying(&["sh", "*"], &copy);

    for name in ["run.sh", "RUN.BAT", "tool.AppImage", "missing.py"] {
        let answer = opened_asking(Some(&json), &path, name, |_| panic!("not asked"));

        assert_eq!(answer.expect("answer"), FileOpen::Runnable, "{name}");
    }

    std::thread::sleep(std::time::Duration::from_millis(200));
    assert!(!copy.exists(), "a rule's program ran");
}

#[cfg(unix)]
#[test]
fn the_program_of_a_rule_is_started_on_the_file_as_one_argument_and_the_system_is_left_out() {
    let (_folder, path) = folder_with(&[("a b; $(x).TXT", b"the text")]);
    let copies = tempfile::tempdir().expect("folder");
    let copy = copies.path().join("copy");

    // The type is in another case than the name, and a rule before it is for another type.
    let answer = opened_with(Some(&copying(&["md", "txt"], &copy)), &path, "a b; $(x).TXT");

    assert_eq!(answer.expect("answer"), FileOpen::Opened);
    wait_for(&copy, b"the text");
}

#[test]
fn a_file_no_rule_is_for_is_not_opened_and_nothing_is_asked() {
    let (_folder, path) = folder_with(&[("a.txt", b"x")]);
    let json = r#"{"version":2,"open":[{"types":["pdf"],"program":"okular"}]}"#;

    // Rules for other types, no settings file, an empty one and no config folder at all: no program for it.
    for json in [Some(json), None, Some("{}")] {
        let answer = opened_asking(json, &path, "a.txt", |_| panic!("not asked"));
        assert_eq!(answer.expect("answer"), FileOpen::NoProgram, "{json:?}");
    }

    let nowhere = block_on(Editor::new(None).open_file(path, "a.txt".to_owned(), |_| panic!("not asked")));
    assert_eq!(nowhere.expect("answer"), FileOpen::NoProgram);
}

#[cfg(unix)]
#[test]
fn a_rule_that_was_not_allowed_starts_nothing_and_does_not_fall_back_to_the_system() {
    let (_folder, path) = folder_with(&[("a.txt", b"x")]);
    let copies = tempfile::tempdir().expect("folder");
    let copy = copies.path().join("copy");

    let refused = opened_asking(Some(&copying(&["txt"], &copy)), &path, "a.txt", |question| {
        assert!(
            question.contains("/cp\""),
            "the question shows the path of what runs: {question}"
        );

        false
    });

    assert_eq!(
        code_and_message(refused),
        (IpcErrorCode::InvalidInput, "the program was not allowed".to_owned())
    );
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(!copy.exists(), "the program ran");
}

#[test]
fn a_rule_allowed_for_the_editor_is_not_asked_about_again_by_enter() {
    let (_folder, path) = folder_with(&[("a.txt", b"x")]);
    let config = tempfile::tempdir().expect("folder");
    let json = r#"{"version":2,"editor":{"program":"true","args":["{file}"]},"open":[{"types":["txt"],"program":"true","args":["{file}"]}]}"#;
    fs::write(config.path().join(SETTINGS_FILE), json).expect("write");
    let editor = editor_in(config.path());

    let first = block_on(editor.external(path.clone(), "a.txt".to_owned(), yes));
    assert!(first.is_ok());

    let second = block_on(editor.open_file(path, "a.txt".to_owned(), |_| panic!("not asked")));
    assert_eq!(second.expect("answer"), FileOpen::Opened);
}

#[test]
fn settings_that_are_not_valid_are_told_and_the_system_is_not_a_fallback() {
    let (folder, path) = folder_with(&[("a.txt", b"x")]);
    fs::create_dir(folder.path().join("inner")).expect("folder");

    let cases = [
        (
            r#"{"open":[{"types":[],"program":"zed"}]}"#,
            "a.txt",
            "an open rule needs at least one type",
        ),
        (
            r#"{"open":[{"types":["*"],"program":"bin/zed"}]}"#,
            "a.txt",
            "an open rule's program must be a name or an absolute path",
        ),
        ("{}", "inner", "the editor opens files, not folders"),
        ("{}", "missing.txt", "the file no longer exists"),
        ("not json", "a.txt", "the settings file is not valid"),
    ];
    for (json, name, text) in cases {
        let refused = opened_asking(Some(json), &path, name, |_| panic!("not asked"));
        let (code, message) = code_and_message(refused);

        assert!(
            matches!(code, IpcErrorCode::InvalidInput | IpcErrorCode::NotFound),
            "{name}: {code:?}"
        );
        assert_eq!(message, text);
    }
}

#[test]
fn too_many_running_programs_are_busy_and_a_place_is_given_back_when_one_ends() {
    let (_folder, path) = folder_with(&[("a.txt", b"x")]);
    let config = tempfile::tempdir().expect("folder");
    let json = r#"{"open":[{"types":["txt"],"program":"true"}]}"#;
    fs::write(config.path().join(SETTINGS_FILE), json).expect("write");
    let editor = editor_in(config.path());
    let places = fill(&editor.running, MAX_RUNNING);

    let refused = block_on(editor.open_file(path.clone(), "a.txt".to_owned(), |_| panic!("not asked")));
    assert_eq!(code(refused), IpcErrorCode::Busy);

    drop(places);
    let started = block_on(editor.open_file(path, "a.txt".to_owned(), yes));
    assert_eq!(started.expect("started"), FileOpen::Opened);
}

#[test]
fn arguments_that_are_not_valid_are_refused_before_a_thread_is_taken() {
    let editor = Editor::new(None);
    let _places = fill(&editor.launches, LAUNCH_THREADS);

    for name in ["", ".", "..", "a/b", "../x", "x\0y", &"n".repeat(300)] {
        let refused = block_on(editor.open_file(crate::commands::testing::root(), name.to_owned(), yes));

        assert_eq!(code(refused), IpcErrorCode::InvalidInput, "{name:?}");
    }
}

#[cfg(unix)]
#[test]
fn a_rule_program_is_given_the_file_and_the_cleaned_environment() {
    let file = Path::new("/home/u/-a file.json");
    let args = ["--".to_owned(), "{file}".to_owned()];

    let command = command(" zed ", &args, file);

    assert_eq!(command.get_program(), "zed");
    assert_eq!(
        command.get_args().collect::<Vec<_>>(),
        ["--", "/home/u/-a file.json"],
        "the placeholder is the path, as one argument"
    );
    assert_ne!(command.get_current_dir(), None);

    // What the AppImage changes is changed for the program too (nothing is, when the app is not in an AppImage).
    let wanted = pairpane_core::shell::appimage_env(std::env::vars_os());
    let given: Vec<_> = command
        .get_envs()
        .map(|(name, value)| (name.to_owned(), value.map(ToOwned::to_owned)))
        .collect();
    assert_eq!(given, wanted);
}

#[test]
fn whatever_a_file_holds_without_a_rule_nothing_opens_it_and_a_rule_opens_it_as_data() {
    let files: &[(&str, &[u8])] = &[
        ("paper.PDF", b"%PDF-1.7"),
        ("notes.json", b"MZ\x90\x00"),
        ("x.config", b"[Desktop Entry]\nType=Application\n"),
        ("noext", b"[Desktop Entry]\nType=Application\n"),
    ];
    let (_folder, path) = folder_with(files);

    for (name, _) in files {
        let answer = opened_asking(None, &path, name, |_| panic!("not asked"));
        assert_eq!(answer.expect("answer"), FileOpen::NoProgram, "{name:?}");
    }

    let rule = r#"{"version":2,"open":[{"types":["*"],"program":"true"}]}"#;
    assert_eq!(
        opened_with(Some(rule), &path, "noext").expect("answer"),
        FileOpen::Opened
    );
}
