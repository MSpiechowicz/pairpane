//! "Open with" and trust: what starts without a dialog, and what is asked about first.

use std::fs;

use pairpane_core::model::{FileOpen, IpcErrorCode};
use pairpane_core::settings::SETTINGS_FILE;
use tauri::async_runtime::block_on;

use super::tests::{Setup, assert_nothing_started, assert_opened_once_and_not_saved, listed, open, open_listed, typed};
use super::*;
use crate::commands::edit::approval_store::APPROVED_FILE;
use crate::commands::edit::open_file::tests::wait_for;
use crate::commands::edit::tests::{code, code_and_message};
use crate::commands::testing::folder_with;

/// Opens `name` with the first choice listed for it, the user answering `answer`.
fn open_first_listed(setup: &Setup, path: &str, name: &str, always: bool, answer: bool) -> CommandResult<FileOpen> {
    let editor = setup.editor();
    let id = listed(&editor, path, name).remove(0).id;

    block_on(editor.open_with(
        path.to_owned(),
        name.to_owned(),
        OpenWithChoice::Listed { id },
        always,
        move |_| answer,
    ))
}

#[cfg(unix)]
#[test]
fn an_application_of_the_users_own_folder_is_listed_and_asked_about_and_nothing_starts_when_refused() {
    let setup = Setup::new();
    setup.entry("user", "mine.desktop", "Mine", &setup.cp, "image/x-zzq;");
    let (_folder, path) = folder_with(&[("a.zzq", b"x")]);

    assert_eq!(listed(&setup.editor(), &path, "a.zzq")[0].name, "Mine");
    let refused = open_first_listed(&setup, &path, "a.zzq", true, false);

    assert_eq!(code(refused), IpcErrorCode::InvalidInput);
    assert_nothing_started(&setup);
    assert!(!setup.config.path().join(SETTINGS_FILE).exists(), "no rule");
    assert!(!setup.config.path().join(APPROVED_FILE).exists());

    // Allowed in the dialog, it starts, the rule is saved and the answer is remembered.
    open_first_listed(&setup, &path, "a.zzq", true, true).expect("opened");
    wait_for(&setup.copy, b"x");
    assert!(setup.settings_text().contains("zzq"));
    assert!(setup.config.path().join(APPROVED_FILE).exists());
}

#[cfg(unix)]
#[test]
fn a_type_a_user_file_gave_does_not_make_an_application_of_the_system_start_without_asking() {
    let setup = Setup::new();
    let user_mime = setup.desktop.path().join("user/mime");
    fs::create_dir_all(&user_mime).expect("make");
    fs::write(user_mime.join("globs2"), "90:application/x-remapped:*.zzq\n").expect("write");
    setup.entry(
        "share",
        "remapped.desktop",
        "Remapped",
        &setup.cp,
        "application/x-remapped;",
    );
    let (_folder, path) = folder_with(&[("a.zzq", b"x")]);

    let refused = open_first_listed(&setup, &path, "a.zzq", false, false);

    assert_eq!(
        code(refused),
        IpcErrorCode::InvalidInput,
        "asked, and the answer was no"
    );
    assert_nothing_started(&setup);
}

#[cfg(unix)]
#[test]
fn a_bare_program_first_found_in_a_folder_the_user_can_write_is_asked_about() {
    let setup = Setup::new();
    let userbin = setup.desktop.path().join("userbin");
    fs::create_dir_all(&userbin).expect("make");
    // A program of the same name as `cp`, which is found first by the lookup the system's applications get.
    fs::write(userbin.join("cp"), "#!/bin/true\n").expect("write");
    setup.entry("share", "viewer.desktop", "Viewer", "cp", "image/x-zzq;");
    let (_folder, path) = folder_with(&[("a.zzq", b"x")]);

    let choices = listed(&setup.editor(), &path, "a.zzq");
    assert_eq!(choices[0].program, "cp", "left as the entry says");

    let refused = open_first_listed(&setup, &path, "a.zzq", false, false);
    assert_eq!(code(refused), IpcErrorCode::InvalidInput);
}

#[cfg(unix)]
#[test]
fn an_id_is_for_the_kind_of_file_it_was_listed_for_only() {
    let setup = Setup::new();
    setup.app("alpha.desktop", "Alpha", false);
    let (_folder, path) = folder_with(&[("a.zzq", b"x"), ("b.txt", b"y")]);
    let editor = setup.editor();
    let id = listed(&editor, &path, "a.zzq").remove(0).id;

    let other = open_listed(&editor, &path, "b.txt", id.clone());
    assert_eq!(code(other), IpcErrorCode::InvalidInput);

    // The same extension in another case is the same kind of file.
    fs::write(std::path::Path::new(&path).join("C.ZZQ"), "z").expect("write");
    open_listed(&editor, &path, "C.ZZQ", id).expect("opened");
    wait_for(&setup.copy, b"z");
}

#[test]
fn nothing_is_listed_for_a_program_or_a_script() {
    let setup = Setup::new();
    setup.settings(r#"{"version":2,"open":[{"types":["*"],"program":"viewer"}]}"#);
    let (_folder, path) = folder_with(&[("run.sh", b"echo")]);

    assert!(listed(&setup.editor(), &path, "run.sh").is_empty());
}

#[cfg(unix)]
#[test]
fn a_name_whose_extension_cannot_be_a_rules_type_is_opened_once_even_with_always() {
    assert_opened_once_and_not_saved("a.b*", b"text");
}

#[test]
fn a_typed_program_must_be_one_a_rule_could_name() {
    let setup = Setup::new();
    let (_folder, path) = folder_with(&[("a.zzq", b"x")]);
    let editor = setup.editor();
    let many = vec!["x"; MAX_ARGS + 1];
    let long = "y".repeat(MAX_ARG_BYTES + 1);

    for choice in [
        typed("xdg-open", &["{file}"]),
        typed("gio", &[]),
        typed("bin/app", &[]),
        typed("", &[]),
        typed("   ", &[]),
        typed("app", &many),
        typed("app", &[&long]),
        typed("app", &["a\0b"]),
    ] {
        let (error, _) = code_and_message(open(&editor, &path, "a.zzq", choice.clone(), true));

        assert_eq!(error, IpcErrorCode::InvalidInput, "{choice:?}");
    }
    assert!(!setup.config.path().join(SETTINGS_FILE).exists());
}

/// Opens `name` with the program typed in; `asked` counts the questions, and the user answers `answer`.
fn open_counting(
    editor: &Editor,
    path: &str,
    name: &str,
    program: &str,
    args: &[&str],
    (asked, answer): (&std::sync::Arc<std::sync::atomic::AtomicUsize>, bool),
) -> CommandResult<FileOpen> {
    let asked = std::sync::Arc::clone(asked);

    block_on(editor.open_with(
        path.to_owned(),
        name.to_owned(),
        typed(program, args),
        false,
        move |_| {
            asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);

            answer
        },
    ))
}

#[cfg(unix)]
#[test]
fn a_program_that_is_not_the_systems_is_asked_about_again_when_its_file_changes() {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let setup = Setup::new();
    let bin = tempfile::tempdir().expect("folder");
    let tool = bin.path().join("mytool");
    fs::copy(&setup.cp, &tool).expect("copy");
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).expect("mode");
    let (program, copy) = (
        tool.to_string_lossy().into_owned(),
        setup.copy.to_string_lossy().into_owned(),
    );
    let (_folder, path) = folder_with(&[("a.txt", b"text")]);
    let editor = setup.editor();
    let asked = std::sync::Arc::new(AtomicUsize::new(0));
    let open_it = |answer: bool| open_counting(&editor, &path, "a.txt", &program, &["{file}", &copy], (&asked, answer));

    open_it(true).expect("opened");
    wait_for(&setup.copy, b"text");
    assert_eq!(asked.load(Ordering::SeqCst), 1);

    // The same file is not asked about again.
    fs::remove_file(&setup.copy).expect("remove");
    open_it(false).expect("opened");
    wait_for(&setup.copy, b"text");
    assert_eq!(asked.load(Ordering::SeqCst), 1);

    // Rewritten, it is another program: asked, and not started when the answer is no.
    fs::remove_file(&setup.copy).expect("remove");
    fs::OpenOptions::new()
        .append(true)
        .open(&tool)
        .expect("open")
        .write_all(b"\0")
        .expect("write");
    let refused = open_it(false);
    assert_eq!(code(refused), IpcErrorCode::InvalidInput);
    assert_eq!(asked.load(Ordering::SeqCst), 2);
    assert_nothing_started(&setup);

    // A refusal is kept for the file as it is, so it is not asked again; written once more it is another file, and is allowed
    // this time, and remembered as that file.
    fs::OpenOptions::new()
        .append(true)
        .open(&tool)
        .expect("open")
        .write_all(b"\0")
        .expect("write");
    open_it(true).expect("opened");
    wait_for(&setup.copy, b"text");
    assert_eq!(asked.load(Ordering::SeqCst), 3);
    fs::remove_file(&setup.copy).expect("remove");
    open_it(false).expect("opened");
    assert_eq!(asked.load(Ordering::SeqCst), 3);
}

#[cfg(unix)]
#[test]
fn an_application_of_the_system_starts_without_a_dialog_and_nothing_is_recorded_for_anything_else() {
    let setup = Setup::new();
    setup.app("alpha.desktop", "Alpha", false);
    let (_folder, path) = folder_with(&[("a.zzq", b"the text"), ("b.txt", b"other")]);
    let editor = setup.editor();
    let id = listed(&editor, &path, "a.zzq").remove(0).id;

    let answer = open_listed(&editor, &path, "a.zzq", id);

    assert_eq!(answer.expect("answer"), FileOpen::Opened);
    wait_for(&setup.copy, b"the text");
    assert!(
        !setup.config.path().join(APPROVED_FILE).exists(),
        "not recorded as allowed"
    );
    assert!(
        !setup.config.path().join(SETTINGS_FILE).exists(),
        "no rule without always"
    );

    // The same program and arguments typed in for another file are asked about: the start before is no allowance.
    let copy = setup.copy.to_string_lossy().into_owned();
    let asked = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let seen = std::sync::Arc::clone(&asked);
    let typed_in = block_on(editor.open_with(
        path,
        "b.txt".to_owned(),
        typed(&setup.cp, &["{file}", &copy]),
        false,
        move |_| {
            seen.store(true, std::sync::atomic::Ordering::SeqCst);

            false
        },
    ));
    assert_eq!(code(typed_in), IpcErrorCode::InvalidInput);
    assert!(asked.load(std::sync::atomic::Ordering::SeqCst));
}

#[cfg(unix)]
#[test]
fn an_application_of_the_system_saved_as_the_rule_for_the_type_is_recorded_so_enter_asks_nothing() {
    let setup = Setup::new();
    setup.app("alpha.desktop", "Alpha", false);
    let (_folder, path) = folder_with(&[("a.zzq", b"one"), ("b.zzq", b"two")]);
    let editor = setup.editor();
    let id = listed(&editor, &path, "a.zzq").remove(0).id;

    let answer = block_on(editor.open_with(
        path.clone(),
        "a.zzq".to_owned(),
        OpenWithChoice::Listed { id },
        true,
        |_| panic!("not asked"),
    ));

    assert_eq!(answer.expect("answer"), FileOpen::Opened);
    wait_for(&setup.copy, b"one");
    assert!(setup.config.path().join(APPROVED_FILE).exists());
    fs::remove_file(&setup.copy).expect("remove");
    let enter = block_on(editor.open_file(path, "b.zzq".to_owned(), |_| panic!("not asked")));
    assert_eq!(enter.expect("answer"), FileOpen::Opened);
    wait_for(&setup.copy, b"two");
}
