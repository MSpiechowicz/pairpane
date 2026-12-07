//! The settings file: what is read, what is refused, and the command line it makes.

use std::ffi::OsString;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use pretty_assertions::assert_eq;

use super::*;

fn loaded(json: &str) -> io::Result<Settings> {
    let folder = tempfile::tempdir().expect("folder");
    let path = folder.path().join(SETTINGS_FILE);
    fs::write(&path, json).expect("write");

    load(&path)
}

fn refused(json: &str) -> String {
    let error = loaded(json).expect_err("refused");

    assert_eq!(error.kind(), ErrorKind::InvalidInput, "{json}");
    assert!(crate::view::is_refusal(&error));

    error.to_string()
}

fn editor(program: &str, args: &[&str]) -> ExternalEditor {
    ExternalEditor {
        program: program.to_owned(),
        args: args.iter().map(|arg| (*arg).to_owned()).collect(),
    }
}

fn file() -> PathBuf {
    if cfg!(windows) {
        "C:\\data\\my file.txt"
    } else {
        "/data/my file.txt"
    }
    .into()
}

fn os(items: &[&str]) -> Vec<OsString> {
    items.iter().map(OsString::from).collect()
}

#[test]
fn a_missing_file_is_the_defaults() {
    let folder = tempfile::tempdir().expect("folder");

    let settings = load(&folder.path().join(SETTINGS_FILE)).expect("load");

    assert_eq!(settings, Settings::default());
    assert_eq!(settings.editor(), None);
}

#[test]
fn an_editor_is_read_with_its_arguments() {
    let settings = loaded(r#"{"version":1,"editor":{"program":"code","args":["--wait","{file}"]}}"#).expect("load");

    assert_eq!(settings.editor(), Some(&editor("code", &["--wait", "{file}"])));
}

#[test]
fn no_editor_an_empty_program_and_a_blank_one_mean_the_built_in_editor() {
    for json in [
        "{}",
        r#"{"version":1}"#,
        r#"{"version":1,"editor":{"program":"","args":["{file}"]}}"#,
        r#"{"editor":{"program":"  "}}"#,
        r#"{"editor":{"program":""}}"#,
    ] {
        assert_eq!(loaded(json).expect("load").editor(), None, "{json}");
    }
}

#[test]
fn a_comment_is_allowed_and_the_args_are_optional() {
    let settings = loaded(r#"{"$comment":"mine","editor":{"program":"vim"}}"#).expect("load");

    assert_eq!(settings.editor(), Some(&editor("vim", &[])));
}

#[test]
fn an_unknown_top_level_key_is_refused_so_a_typo_is_not_a_silent_built_in_editor() {
    assert_eq!(
        refused(r#"{"editer":{"program":"vim"}}"#),
        "the settings file is not valid"
    );
    assert_eq!(
        refused(r#"{"$comment":"mine","other":1}"#),
        "the settings file is not valid"
    );
}

#[test]
fn a_file_that_is_not_valid_is_refused_with_a_fixed_text() {
    for json in [
        "",
        "not json",
        "[]",
        r#"{"version":3,"editor":{"program":"code"}}"#,
        r#"{"version":0}"#,
        r#"{"version":"1"}"#,
        r#"{"open":"pdf"}"#,
        r#"{"open":[{"types":["pdf"]}]}"#,
        r#"{"open":[{"types":["pdf"],"program":"okular","shell":true}]}"#,
        r#"{"editor":"code"}"#,
        r#"{"editor":{"program":"code","shell":true}}"#,
        r#"{"editor":{"program":1}}"#,
        r#"{"editor":{"program":"code","args":[1]}}"#,
    ] {
        assert_eq!(refused(json), "the settings file is not valid", "{json}");
    }
}

#[test]
fn a_program_is_a_name_or_an_absolute_path() {
    let absolute = if cfg!(windows) {
        r"C:\\tools\\ed.exe"
    } else {
        "/usr/bin/ed"
    };
    loaded(&format!(r#"{{"editor":{{"program":"{absolute}"}}}}"#)).expect("an absolute path");
    loaded(r#"{"editor":{"program":"my editor"}}"#).expect("a name with a space");

    for program in ["bin/ed", "./ed", "../ed", "a/b/c", "ed\\u0000"] {
        let json = format!(r#"{{"editor":{{"program":"{program}"}}}}"#);

        assert_eq!(
            refused(&json),
            "the editor program must be a name or an absolute path",
            "{program}"
        );
    }
}

#[test]
fn a_bare_name_is_one_plain_name_and_on_windows_has_no_drive_or_stream() {
    for windows in [false, true] {
        for name in ["code", "my editor", "ed.exe", "ed-2"] {
            assert!(is_bare_name(name, windows), "{name} {windows}");
        }

        for name in ["", ".", "..", "bin/ed", "./ed", "../ed", "a/b"] {
            assert!(!is_bare_name(name, windows), "{name:?} {windows}");
        }
    }

    // A backslash is a separator on Windows only; a colon is refused there only.
    assert!(is_bare_name("a\\b", false));
    assert!(is_bare_name("a:b", false));
    for name in ["a\\b", "C:evil.exe", "C:", "c:..\\evil", "ed.exe:stream", ":x"] {
        assert!(!is_bare_name(name, true), "{name}");
    }
}

#[test]
fn the_revision_follows_the_bytes_of_the_file() {
    let folder = tempfile::tempdir().expect("folder");
    let path = folder.path().join(SETTINGS_FILE);
    assert_eq!(load_with_revision(&path).expect("missing").1, 0);

    fs::write(&path, r#"{"editor":{"program":"a"}}"#).expect("write");
    let first = load_with_revision(&path).expect("first").1;
    assert_ne!(first, 0);
    assert_eq!(load_with_revision(&path).expect("again").1, first);

    fs::write(&path, r#"{"editor":{"program":"b"}}"#).expect("write");
    assert_ne!(load_with_revision(&path).expect("second").1, first);
}

#[test]
fn a_file_over_the_cap_is_refused() {
    let padding = " ".repeat(usize::try_from(MAX_SETTINGS).expect("fits"));

    assert_eq!(refused(&format!("{{}}{padding}")), "the settings file is not valid");
}

#[cfg(unix)]
#[test]
fn something_that_is_not_a_file_is_refused_and_a_pipe_is_not_waited_on() {
    let folder = tempfile::tempdir().expect("folder");
    crate::view::testing::fifo(folder.path(), "pipe");
    let pipe = folder.path().join("pipe");

    for path in [folder.path(), pipe.as_path()] {
        let error = load(path).expect_err("refused");

        assert_eq!(error.to_string(), "the settings file is not valid");
    }
}

#[cfg(unix)]
#[test]
fn a_file_that_cannot_be_read_has_its_own_text() {
    use std::os::unix::fs::PermissionsExt;

    // Root reads anything.
    if rustix::process::geteuid().is_root() {
        return;
    }

    let folder = tempfile::tempdir().expect("folder");
    let path = folder.path().join(SETTINGS_FILE);
    fs::write(&path, "{}").expect("write");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).expect("chmod");

    let error = load(&path).expect_err("refused");

    assert_eq!(error.to_string(), "the settings file cannot be read");
    assert!(crate::view::is_refusal(&error));
}

#[test]
fn ensure_creates_the_defaults_with_their_folder_and_leaves_a_file_alone() {
    let folder = tempfile::tempdir().expect("folder");
    let path = folder.path().join("config").join(SETTINGS_FILE);

    ensure(&path).expect("ensure");

    // The file made is valid and has no editor yet.
    assert_eq!(load(&path).expect("load").editor(), None);
    let text = fs::read_to_string(&path).expect("read");
    assert!(
        text.contains("\"version\": 1") && text.contains("\"program\": \"\""),
        "{text}"
    );

    fs::write(&path, r#"{"editor":{"program":"vim"}}"#).expect("edit");
    ensure(&path).expect("ensure again");

    assert_eq!(load(&path).expect("load").editor(), Some(&editor("vim", &[])));
}

#[test]
fn the_file_replaces_only_an_argument_that_is_exactly_the_placeholder() {
    let (program, args) = argv(
        &editor("code", &["--wait", "{file}", "--goto={file}", "{file} "]),
        &file(),
    );

    assert_eq!(program, OsString::from("code"));
    assert_eq!(args[0], OsString::from("--wait"));
    assert_eq!(args[1], file().into_os_string());
    assert_eq!(args[2], OsString::from("--goto={file}"));
    assert_eq!(args[3], OsString::from("{file} "));
    assert_eq!(args.len(), 4);
}

#[test]
fn the_file_is_added_last_when_no_argument_is_the_placeholder() {
    let (_, args) = argv(&editor("kitty", &["vim", "-n"]), &file());
    assert_eq!(args, [os(&["vim", "-n"]), vec![file().into_os_string()]].concat());

    let (_, none) = argv(&editor("gedit", &[]), &file());
    assert_eq!(none, vec![file().into_os_string()]);
}

#[test]
fn a_name_with_spaces_and_quotes_is_one_argument() {
    let tricky = Path::new(if cfg!(windows) {
        "C:\\a b\\$(x) \"q\" ; y.txt"
    } else {
        "/a b/$(x) \"q\" ; y.txt"
    });

    let (_, args) = argv(&editor("ed", &["{file}"]), tricky);

    assert_eq!(args, vec![tricky.as_os_str().to_owned()]);
}

fn rule(types: &[&str], program: &str, args: &[&str]) -> OpenRule {
    OpenRule {
        types: types.iter().map(|kind| (*kind).to_owned()).collect(),
        program: program.to_owned(),
        args: args.iter().map(|arg| (*arg).to_owned()).collect(),
    }
}

/// The program of the rule that opens `name` under `json`.
fn opened_by(json: &str, name: &str) -> Option<String> {
    let settings = loaded(json).expect("load");

    settings.open_rule(name).map(|rule| rule.program.clone())
}

const RULES: &str = r#"{"version":2,"open":[
    {"types":["json","md"],"program":"zed","args":["{file}"]},
    {"types":["PDF"],"program":"okular","args":["--","{file}"]},
    {"types":["json","*"],"program":"fallback"}
]}"#;

#[test]
fn version_2_with_open_rules_is_read() {
    let settings = loaded(RULES).expect("load");

    assert_eq!(
        settings.open_rule("a.json"),
        Some(&rule(&["json", "md"], "zed", &["{file}"]))
    );
    assert_eq!(
        settings.open_rule("a.pdf"),
        Some(&rule(&["PDF"], "okular", &["--", "{file}"]))
    );
}

#[test]
fn version_1_and_files_without_a_version_are_still_read_and_open_nothing() {
    for json in [
        "{}",
        r#"{"version":1}"#,
        r#"{"version":2}"#,
        r#"{"version":1,"editor":{"program":"vim"}}"#,
    ] {
        let settings = loaded(json).expect("load");

        assert_eq!(settings.open_rule("a.json"), None, "{json}");
    }

    assert_eq!(Settings::default().open_rule("a.json"), None);
}

#[test]
fn the_first_rule_that_matches_wins() {
    // `json` is in the first and the last rule; the catch-all comes after the others.
    assert_eq!(opened_by(RULES, "a.json").as_deref(), Some("zed"));
    assert_eq!(opened_by(RULES, "a.md").as_deref(), Some("zed"));
    assert_eq!(opened_by(RULES, "a.pdf").as_deref(), Some("okular"));
    assert_eq!(opened_by(RULES, "a.txt").as_deref(), Some("fallback"));
}

#[test]
fn a_type_is_matched_without_regard_to_case_in_the_rule_and_in_the_name() {
    assert_eq!(opened_by(RULES, "REPORT.Pdf").as_deref(), Some("okular"));
    assert_eq!(opened_by(RULES, "a.JSON").as_deref(), Some("zed"));
    assert_eq!(
        opened_by(r#"{"open":[{"types":["JsOn"],"program":"zed"}]}"#, "a.json").as_deref(),
        Some("zed")
    );
}

#[test]
fn only_the_text_after_the_last_dot_is_the_extension() {
    let json = r#"{"open":[{"types":["gz"],"program":"zip"},{"types":["tar"],"program":"tar"}]}"#;

    assert_eq!(opened_by(json, "a.tar.gz").as_deref(), Some("zip"));
    assert_eq!(opened_by(json, "a.gz.tar").as_deref(), Some("tar"));
    assert_eq!(opened_by(json, "gz"), None, "a name is not an extension");
    assert_eq!(opened_by(json, "a.gzip"), None);
}

#[test]
fn a_name_without_an_extension_is_matched_by_the_catch_all_only() {
    let kinds = r#"{"open":[{"types":["bashrc","","a"],"program":"x"}]}"#;
    assert!(
        loaded(kinds).is_err(),
        "an empty type is refused, so this file is not read at all"
    );

    let named = r#"{"open":[{"types":["bashrc","Makefile","b"],"program":"x"}]}"#;
    let any = r#"{"open":[{"types":["bashrc","Makefile","b"],"program":"x"},{"types":["*"],"program":"any"}]}"#;

    for name in ["Makefile", ".bashrc", "notes.", "a.", ".", "..", ""] {
        assert_eq!(opened_by(named, name), None, "{name:?}");
        assert_eq!(opened_by(any, name).as_deref(), Some("any"), "{name:?}");
    }

    // A leading dot is not an extension, but a later one is.
    assert_eq!(opened_by(named, ".a.b").as_deref(), Some("x"));
}

#[test]
fn the_catch_all_matches_every_file_and_loses_to_an_earlier_rule() {
    let json = r#"{"open":[{"types":["pdf"],"program":"okular"},{"types":["*"],"program":"any"}]}"#;

    assert_eq!(opened_by(json, "a.pdf").as_deref(), Some("okular"));
    assert_eq!(opened_by(json, "a.zip").as_deref(), Some("any"));
    assert_eq!(opened_by(json, "noext").as_deref(), Some("any"));
}

#[test]
fn an_open_rule_with_an_unusable_program_is_refused_in_words() {
    for program in ["", "  ", "bin/zed", "./zed", "zed\\u0000"] {
        let json = format!(r#"{{"open":[{{"types":["json"],"program":"{program}"}}]}}"#);

        assert_eq!(
            refused(&json),
            "an open rule's program must be a name or an absolute path",
            "{program:?}"
        );
    }

    // A later rule is checked as well, and one that is fine is not an excuse.
    refused(r#"{"open":[{"types":["a"],"program":"ok"},{"types":["b"],"program":"a/b"}]}"#);
}

#[test]
fn an_open_rule_cannot_name_the_systems_opener() {
    // An absolute path of the other kind of system is no absolute path here, and is refused as one.
    let absolute = if cfg!(windows) {
        "C:\\\\Windows\\\\xdg-open.exe"
    } else {
        "/usr/bin/xdg-open"
    };
    for program in [
        "xdg-open",
        absolute,
        "gio",
        "kde-open5",
        "open",
        "explorer.exe",
        "C:\\\\Windows\\\\explorer.exe",
        "RunDLL32",
    ] {
        let json = format!(r#"{{"open":[{{"types":["pdf"],"program":"{program}"}}]}}"#);

        assert_eq!(
            refused(&json),
            "an open rule cannot name the system's opener: it would open any file, and could run one",
            "{program:?}"
        );
    }

    loaded(r#"{"open":[{"types":["pdf"],"program":"okular"}]}"#).expect("a program of its own");
}

#[test]
fn an_open_rule_without_types_is_refused_in_words() {
    assert_eq!(
        refused(r#"{"open":[{"types":[],"program":"zed"}]}"#),
        "an open rule needs at least one type"
    );
}

#[test]
fn an_open_rule_type_is_an_extension_without_a_dot_or_a_star() {
    for kind in ["", ".json", "tar.gz", "a/b", "a\\\\b", "a\\u0000", "**", "*.json"] {
        let json = format!(r#"{{"open":[{{"types":["pdf","{kind}"],"program":"zed"}}]}}"#);

        assert_eq!(
            refused(&json),
            "an open rule's type must be an extension without a dot, or *",
            "{kind:?}"
        );
    }

    loaded(r#"{"open":[{"types":["pdf","*","c++","7z"],"program":"zed"}]}"#).expect("good types");
}

#[test]
fn a_rule_is_started_with_its_arguments_like_the_editor() {
    let args = ["--".to_owned(), "{file}".to_owned()];

    let (program, line) = command_line(" okular ", &args, &file());

    assert_eq!(program, OsString::from("okular"));
    assert_eq!(line, [os(&["--"]), vec![file().into_os_string()]].concat());

    let (_, last) = command_line("viewer", &[], &file());
    assert_eq!(last, vec![file().into_os_string()]);
}
