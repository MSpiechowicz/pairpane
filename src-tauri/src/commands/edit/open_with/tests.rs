//! "Open with": what is listed, what an id of the list starts without a dialog, and what a typed program needs.

use std::fs;
use std::path::PathBuf;

use pairpane_core::model::{FileOpen, IpcErrorCode, OpenSource};
use pairpane_core::open_with::{Dirs, Trust};
use pairpane_core::settings::SETTINGS_FILE;
use tauri::async_runtime::block_on;

use super::*;
use crate::commands::edit::approval_store::APPROVED_FILE;
use crate::commands::edit::launch::resolve_program;
use crate::commands::edit::open_file::tests::wait_for;
use crate::commands::edit::tests::{code, editor_in, yes};
use crate::commands::testing::folder_with;

/// Trusts what is under one of `roots`, as the real thing does for what root owns, and finds bare programs in `bins`.
struct Roots {
    roots: Vec<PathBuf>,
    bins: Vec<PathBuf>,
}

impl Trust for Roots {
    fn is_system(&self, path: &Path) -> bool {
        self.roots.iter().any(|root| path.starts_with(root))
    }

    fn bin_dirs(&self) -> Vec<PathBuf> {
        self.bins.clone()
    }
}

/// A config folder and a desktop: its `share` folder is the system's (it has the type of `.zzq`), its `user` folder is the
/// user's own.
pub(super) struct Setup {
    pub(super) config: tempfile::TempDir,
    pub(super) desktop: tempfile::TempDir,
    /// Where the programs of these tests copy the file to.
    pub(super) copy: PathBuf,
    /// The path of `cp`, which the applications run.
    pub(super) cp: String,
}

impl Setup {
    pub(super) fn new() -> Self {
        let desktop = tempfile::tempdir().expect("folder");
        fs::create_dir_all(desktop.path().join("share/mime")).expect("make");
        fs::write(desktop.path().join("share/mime/globs2"), "50:image/x-zzq:*.zzq\n").expect("write");
        let copy = desktop.path().join("copy");
        let cp = resolve_program("cp", std::env::var_os("PATH").as_deref()).expect("cp is installed");

        Self {
            config: tempfile::tempdir().expect("folder"),
            desktop,
            copy,
            cp,
        }
    }

    /// An application of the system for `.zzq` that copies the file to `self.copy`: it can only do that when it got the
    /// file as one argument. The system's, so it is started without asking.
    pub(super) fn app(&self, id: &str, name: &str, default: bool) {
        self.entry("share", id, name, &self.cp, "image/x-zzq;");

        if default {
            fs::create_dir_all(self.desktop.path().join("config")).expect("make");
            fs::write(
                self.desktop.path().join("config/mimeapps.list"),
                format!("[Default Applications]\nimage/x-zzq={id}\n"),
            )
            .expect("write");
        }
    }

    /// An application in a folder `share` (the system's) or `user` (the user's), running `program`, for `types`.
    pub(super) fn entry(&self, share: &str, id: &str, name: &str, program: &str, types: &str) {
        let folder = self.desktop.path().join(share).join("applications");
        fs::create_dir_all(&folder).expect("make");
        fs::write(
            folder.join(id),
            format!(
                "[Desktop Entry]\nType=Application\nName={name}\nExec={program} %f {}\nMimeType={types}\n",
                self.copy.display()
            ),
        )
        .expect("write");
    }

    pub(super) fn settings(&self, json: &str) {
        fs::write(self.config.path().join(SETTINGS_FILE), json).expect("write");
    }

    pub(super) fn settings_text(&self) -> String {
        fs::read_to_string(self.config.path().join(SETTINGS_FILE)).expect("read")
    }

    pub(super) fn editor(&self) -> Editor {
        let root = self.desktop.path().to_owned();
        let mut editor = editor_in(self.config.path());

        editor.desktop = Dirs::from_vars(Some(root.join("home")), |name| match name {
            "XDG_DATA_HOME" => Some(root.join("user").to_string_lossy().into_owned()),
            "XDG_DATA_DIRS" => Some(root.join("share").to_string_lossy().into_owned()),
            "XDG_CONFIG_HOME" => Some(root.join("config").to_string_lossy().into_owned()),
            "XDG_CONFIG_DIRS" => Some(root.join("etc").to_string_lossy().into_owned()),
            _ => None,
        });
        // What is under `share` is the system's, and so is the folder `cp` is in; a bare name is looked for in `userbin`
        // (the user's) and then there.
        let cp_folder = Path::new(&self.cp).parent().expect("a folder").to_owned();
        editor.trust = Arc::new(Roots {
            roots: vec![root.join("share"), cp_folder.clone()],
            bins: vec![root.join("userbin"), cp_folder],
        });

        editor
    }
}

pub(super) fn typed(program: &str, args: &[&str]) -> OpenWithChoice {
    OpenWithChoice::Typed {
        program: program.to_owned(),
        args: args.iter().map(ToString::to_string).collect(),
    }
}

pub(super) fn listed(editor: &Editor, path: &str, name: &str) -> Vec<OpenChoice> {
    block_on(editor.open_with_list(path.to_owned(), name.to_owned())).expect("listed")
}

pub(super) fn open(
    editor: &Editor,
    path: &str,
    name: &str,
    choice: OpenWithChoice,
    always: bool,
) -> CommandResult<FileOpen> {
    block_on(editor.open_with(path.to_owned(), name.to_owned(), choice, always, yes))
}

pub(super) fn refused_asking(
    editor: &Editor,
    path: &str,
    name: &str,
    choice: OpenWithChoice,
    always: bool,
) -> CommandResult<FileOpen> {
    block_on(editor.open_with(path.to_owned(), name.to_owned(), choice, always, |_| false))
}

/// Opens `name` with the listed `id` and nobody is asked: it starts, or is refused, without a question.
pub(super) fn open_listed(editor: &Editor, path: &str, name: &str, id: String) -> CommandResult<FileOpen> {
    block_on(editor.open_with(
        path.to_owned(),
        name.to_owned(),
        OpenWithChoice::Listed { id },
        false,
        |_| panic!("not asked"),
    ))
}

/// What is shown of a choice: its name, program and source, and whether it is the default.
fn shown(choices: &[OpenChoice]) -> Vec<(&str, &str, OpenSource, bool)> {
    choices
        .iter()
        .map(|choice| {
            (
                choice.name.as_str(),
                choice.program.as_str(),
                choice.source,
                choice.default,
            )
        })
        .collect()
}

#[cfg(target_os = "linux")]
#[test]
fn the_list_has_the_applications_of_the_type_the_default_first_then_the_programs_of_the_rules() {
    let setup = Setup::new();
    setup.app("alpha.desktop", "Alpha", false);
    setup.app("beta.desktop", "Beta", true);
    setup.settings(
        &serde_json::json!({
            "version": 2,
            "open": [
                {"types": ["pdf"], "program": "okular", "args": ["--", "{file}"]},
                {"types": ["zzq"], "program": "/opt/bin/viewer"},
                {"types": ["md"], "program": "okular", "args": ["--", "{file}"]},
            ],
        })
        .to_string(),
    );
    let (_folder, path) = folder_with(&[("a.ZZQ", b"x")]);

    let choices = listed(&setup.editor(), &path, "a.ZZQ");

    let copy = |name: &str| setup.desktop.path().join(name);
    assert_eq!(
        shown(&choices),
        [
            ("Beta", setup.cp.as_str(), OpenSource::App, true),
            ("Alpha", setup.cp.as_str(), OpenSource::App, false),
            ("okular", "okular", OpenSource::Rule, false),
            ("viewer", "/opt/bin/viewer", OpenSource::Rule, false),
        ],
        "{:?}",
        copy("x")
    );
    assert_eq!(choices[0].args, ["{file}", &setup.copy.to_string_lossy()]);

    let ids: HashSet<_> = choices.iter().map(|choice| choice.id.as_str()).collect();
    assert_eq!(ids.len(), 4);
    assert!(ids.iter().all(|id| id.len() == 32));
}

#[test]
fn a_name_without_an_extension_or_a_known_type_lists_the_rules_only() {
    let setup = Setup::new();
    setup.app("alpha.desktop", "Alpha", false);
    setup.settings(r#"{"version":2,"open":[{"types":["*"],"program":"viewer"}]}"#);
    let (_folder, path) = folder_with(&[("a", b"x")]);
    let editor = setup.editor();

    for name in ["README", "a.unknownext"] {
        assert_eq!(
            shown(&listed(&editor, &path, name)),
            [("viewer", "viewer", OpenSource::Rule, false)],
            "{name}"
        );
    }
}

#[test]
fn settings_that_are_not_valid_do_not_stop_the_list() {
    let setup = Setup::new();
    setup.settings("not json");
    let (_folder, path) = folder_with(&[("a.zzq", b"x")]);

    assert!(
        listed(&setup.editor(), &path, "a.zzq")
            .iter()
            .all(|choice| choice.source == OpenSource::App)
    );
}

#[cfg(unix)]
#[test]
fn a_typed_program_is_asked_about_once_and_the_rule_it_is_saved_as_opens_files_with_no_question() {
    let setup = Setup::new();
    setup.settings(r#"{"$comment":"mine","version":1,"editor":{"program":"code"}}"#);
    let (_folder, path) = folder_with(&[("a.zzq", b"one"), ("b.zzq", b"two")]);
    let editor = setup.editor();
    let copy = setup.copy.to_string_lossy().into_owned();
    let mut questions = Vec::new();
    let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = asked.clone();

    let answer = block_on(editor.open_with(
        path.clone(),
        "a.zzq".to_owned(),
        typed("cp", &["{file}", &copy]),
        true,
        move |question| {
            log.lock().expect("lock").push(question);

            true
        },
    ));

    assert_eq!(answer.expect("answer"), FileOpen::Opened);
    wait_for(&setup.copy, b"one");
    questions.extend(asked.lock().expect("lock").drain(..));
    assert_eq!(questions.len(), 1);
    assert!(questions[0].contains("remember"), "{}", questions[0]);
    assert!(
        questions[0].contains(&format!("{:?}", setup.cp)),
        "the question shows the path: {}",
        questions[0]
    );

    // The rule is in the settings, before the others, and the rest of the file stays.
    let saved: serde_json::Value = serde_json::from_str(&setup.settings_text()).expect("json");
    assert_eq!(saved["$comment"], "mine");
    assert_eq!(saved["editor"]["program"], "code");
    assert_eq!(saved["version"], 2);
    // The program is the path that was asked about, not the name that was typed.
    assert_eq!(
        saved["open"][0],
        serde_json::json!({"types": ["zzq"], "program": setup.cp, "args": ["{file}", copy]})
    );

    // Enter on another file of the type opens it with that rule, and nobody is asked.
    fs::remove_file(&setup.copy).expect("remove");
    let again = block_on(editor.open_file(path.clone(), "b.zzq".to_owned(), |_| panic!("not asked")));
    assert_eq!(again.expect("answer"), FileOpen::Opened);
    wait_for(&setup.copy, b"two");

    // And the same typed program once more is not asked about either.
    fs::remove_file(&setup.copy).expect("remove");
    let once_more =
        block_on(
            editor.open_with(path, "a.zzq".to_owned(), typed("cp", &["{file}", &copy]), false, |_| {
                panic!("not asked")
            }),
        );
    assert_eq!(once_more.expect("answer"), FileOpen::Opened);
    wait_for(&setup.copy, b"one");
}

#[cfg(unix)]
#[test]
fn a_program_the_user_does_not_allow_is_not_started_and_no_rule_is_saved() {
    let setup = Setup::new();
    let (_folder, path) = folder_with(&[("a.zzq", b"x")]);
    let editor = setup.editor();
    let copy = setup.copy.to_string_lossy().into_owned();

    let refused = refused_asking(&editor, &path, "a.zzq", typed("cp", &["{file}", &copy]), true);

    assert_eq!(code(refused), IpcErrorCode::InvalidInput);
    assert_nothing_started(&setup);
    assert!(!setup.config.path().join(SETTINGS_FILE).exists());
}

#[cfg(unix)]
#[test]
fn a_settings_file_that_is_not_valid_is_not_written_over_and_nothing_starts() {
    let setup = Setup::new();
    setup.settings("not json");
    let (_folder, path) = folder_with(&[("a.zzq", b"x")]);
    let copy = setup.copy.to_string_lossy().into_owned();

    // Nobody is asked: what would stop the rule from being saved is found first.
    let refused = block_on(setup.editor().open_with(
        path,
        "a.zzq".to_owned(),
        typed("cp", &["{file}", &copy]),
        true,
        |_| panic!("not asked"),
    ));

    assert_eq!(code(refused), IpcErrorCode::InvalidInput);
    assert_eq!(setup.settings_text(), "not json");
    assert!(!setup.config.path().join(APPROVED_FILE).exists());
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert!(!setup.copy.exists());
}

/// Opens the file `name` (that holds `text`) with a typed program, always: it starts, and no rule is saved.
#[cfg(unix)]
pub(super) fn assert_opened_once_and_not_saved(name: &str, text: &[u8]) {
    let setup = Setup::new();
    let (_folder, path) = folder_with(&[(name, text)]);
    let copy = setup.copy.to_string_lossy().into_owned();

    let answer = open(&setup.editor(), &path, name, typed("cp", &["{file}", &copy]), true);

    assert_eq!(answer.expect("answer"), FileOpen::Opened);
    wait_for(&setup.copy, text);
    assert!(!setup.config.path().join(SETTINGS_FILE).exists());
}

/// Whether the program of a refused open ran, after a moment.
#[cfg(unix)]
pub(super) fn assert_nothing_started(setup: &Setup) {
    std::thread::sleep(std::time::Duration::from_millis(200));

    assert!(!setup.copy.exists(), "a program ran");
}

#[cfg(unix)]
#[test]
fn a_name_without_an_extension_is_opened_once_and_not_saved() {
    assert_opened_once_and_not_saved("README", b"text");
}

#[test]
fn a_program_or_a_script_is_not_run_and_nothing_is_saved() {
    let setup = Setup::new();
    let (_folder, path) = folder_with(&[("run.sh", b"echo")]);
    let editor = setup.editor();

    for (name, choice) in [
        ("run.sh", typed("cp", &["{file}", "x"])),
        ("tool.AppImage", typed("cp", &[])),
    ] {
        let answer = block_on(editor.open_with(path.clone(), name.to_owned(), choice, true, |_| panic!("not asked")));

        assert_eq!(answer.expect("answer"), FileOpen::Runnable, "{name}");
    }
    assert!(!setup.config.path().join(SETTINGS_FILE).exists());
}

#[test]
fn an_id_that_was_never_given_or_is_of_a_list_too_old_is_refused_and_the_last_few_lists_are_kept() {
    let setup = Setup::new();
    setup.app("alpha.desktop", "Alpha", false);
    let (_folder, path) = folder_with(&[("a.zzq", b"x")]);
    let editor = setup.editor();
    let oldest = listed(&editor, &path, "a.zzq")[0].id.clone();
    let refuses = |id: &str| {
        let refused = open_listed(&editor, &path, "a.zzq", id.to_owned());

        refused.is_err_and(|error| error.code() == IpcErrorCode::InvalidInput)
    };

    for id in ["0".repeat(32).as_str(), ""] {
        assert!(refuses(id), "{id:?}");
    }

    // A list asked for again does not take away what the first one gave, until more than the last few have been made.
    for _ in 1..KEPT_LISTS {
        listed(&editor, &path, "a.zzq");
    }
    assert!(
        !refuses(&oldest),
        "still known: it starts, and a stale one would be refused"
    );
    listed(&editor, &path, "a.zzq");
    assert!(refuses(&oldest));
}

#[test]
fn saving_a_rule_without_a_place_for_settings_is_refused_before_anything_starts() {
    let (_folder, path) = folder_with(&[("a.zzq", b"x")]);
    let editor = Editor::new(None);

    let refused = open(&editor, &path, "a.zzq", typed("cp", &["{file}", "x"]), true);

    assert_eq!(code(refused), IpcErrorCode::Unsupported);
}

#[cfg(unix)]
#[test]
fn forgetting_makes_a_program_that_was_allowed_asked_about_again() {
    let setup = Setup::new();
    let (_folder, path) = folder_with(&[("a.zzq", b"x")]);
    let editor = setup.editor();
    let copy = setup.copy.to_string_lossy().into_owned();
    open(&editor, &path, "a.zzq", typed("cp", &["{file}", &copy]), false).expect("opened");
    assert!(setup.config.path().join(APPROVED_FILE).exists());

    block_on(editor.forget_approvals()).expect("forgotten");

    assert!(!setup.config.path().join(APPROVED_FILE).exists());
    let refused = refused_asking(&editor, &path, "a.zzq", typed("cp", &["{file}", &copy]), false);
    assert_eq!(
        code(refused),
        IpcErrorCode::InvalidInput,
        "asked, and the answer was no"
    );
}
