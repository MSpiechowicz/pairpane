//! Writing the rule "Open with" saves: what changes in the file and what stays, and what is refused.

use std::fs;
use std::io::ErrorKind;

use serde_json::{Value, json};

use super::*;

fn args(args: &[&str]) -> Vec<String> {
    args.iter().map(ToString::to_string).collect()
}

/// Adds the rule to the settings file holding `text` (none: no file), and gives the folder and the file as it is after.
fn added(text: Option<&str>, extension: &str, program: &str) -> (tempfile::TempDir, io::Result<()>) {
    let folder = tempfile::tempdir().expect("folder");
    if let Some(text) = text {
        fs::write(folder.path().join("settings.json"), text).expect("write");
    }

    let result = add_open_rule(
        &folder.path().join("settings.json"),
        extension,
        program,
        &args(&["--", "{file}"]),
    );

    (folder, result)
}

fn read(folder: &tempfile::TempDir) -> Value {
    serde_json::from_slice(&fs::read(folder.path().join("settings.json")).expect("read")).expect("json")
}

#[test]
fn a_missing_file_is_made_with_the_rule_and_version_2() {
    let (folder, result) = added(None, "pdf", "okular");

    result.expect("written");
    assert_eq!(
        read(&folder),
        json!({"version": 2, "open": [{"types": ["pdf"], "program": "okular", "args": ["--", "{file}"]}]})
    );
    // And the settings read it as a rule.
    let settings = load(&folder.path().join("settings.json")).expect("loads");
    assert_eq!(settings.open_rule("a.PDF").expect("rule").program, "okular");
}

#[test]
fn the_other_keys_and_the_comment_stay_and_the_text_is_indented_by_two_spaces() {
    let text = r#"{"$comment":"mine","version":1,"editor":{"program":"code","args":["{file}"]}}"#;

    let (folder, result) = added(Some(text), "json", "zeditor");

    result.expect("written");
    let value = read(&folder);
    assert_eq!(value["$comment"], "mine");
    assert_eq!(value["editor"], json!({"program": "code", "args": ["{file}"]}));
    assert_eq!(value["version"], 2);
    assert_eq!(value["open"][0]["program"], "zeditor");

    let written = fs::read_to_string(folder.path().join("settings.json")).expect("read");
    assert!(written.contains("\n  \"version\": 2"), "{written}");
    assert!(written.ends_with("}\n"));
}

#[test]
fn the_extension_moves_from_the_other_rules_and_an_emptied_rule_is_dropped() {
    let text = json!({
        "version": 2,
        "open": [
            {"types": ["md", "JSON", "toml"], "program": "a"},
            {"types": ["Json"], "program": "b"},
            {"types": ["*"], "program": "c"},
        ],
    })
    .to_string();

    let (folder, result) = added(Some(&text), "Json", "zeditor");

    result.expect("written");
    let value = read(&folder);
    let rules = value["open"].as_array().expect("list");
    assert_eq!(rules.len(), 3);
    assert_eq!(rules[0]["types"], json!(["json"]));
    assert_eq!(rules[0]["program"], "zeditor");
    assert_eq!(rules[1], json!({"types": ["md", "toml"], "program": "a"}));
    assert_eq!(rules[2], json!({"types": ["*"], "program": "c"}));
}

#[test]
fn a_file_that_is_not_valid_settings_is_refused_and_left_as_it_is() {
    let bad = [
        "not json",
        "[]",
        r#"{"version":3}"#,
        r#"{"unknown":1}"#,
        r#"{"open":{}}"#,
        r#"{"open":[{"types":["x"],"program":"xdg-open"}]}"#,
        "",
    ];

    for text in bad {
        let (folder, result) = added(Some(text), "pdf", "okular");

        let error = result.expect_err(text);
        assert_eq!(error.kind(), ErrorKind::InvalidInput, "{text}");
        assert_eq!(
            fs::read_to_string(folder.path().join("settings.json")).expect("read"),
            text
        );
    }
}

#[test]
fn a_program_or_a_type_that_could_not_be_a_rule_is_refused_before_the_file_is_touched() {
    let folder = tempfile::tempdir().expect("folder");
    let file = folder.path().join("settings.json");

    for (extension, program) in [
        ("pdf", "xdg-open"),
        ("pdf", "bin/okular"),
        ("pdf", " "),
        ("*", "okular"),
        ("a.b", "okular"),
        ("", "okular"),
    ] {
        let error = add_open_rule(&file, extension, program, &[]).expect_err(program);

        assert_eq!(error.kind(), ErrorKind::InvalidInput, "{extension} {program}");
    }

    assert!(!file.exists());
}

#[test]
fn a_file_that_would_grow_past_the_limit_is_refused_and_no_temporary_file_is_left() {
    let folder = tempfile::tempdir().expect("folder");
    let file = folder.path().join("settings.json");
    fs::write(&file, r#"{"version":2}"#).expect("write");
    let long = vec!["x".repeat(1000); 70];

    let error = add_open_rule(&file, "pdf", "okular", &long).expect_err("too big");

    assert_eq!(error.kind(), ErrorKind::InvalidInput);
    assert_eq!(fs::read_to_string(&file).expect("read"), r#"{"version":2}"#);
    let names: Vec<_> = fs::read_dir(folder.path()).expect("list").collect();
    assert_eq!(names.len(), 1, "{names:?}");
}

#[test]
fn the_type_is_made_lower_case_the_way_it_is_matched_by_ascii_case_only() {
    let (folder, result) = added(None, "PdF", "okular");
    result.expect("written");
    assert_eq!(read(&folder)["open"][0]["types"], json!(["pdf"]));

    let (folder, result) = added(None, "ÄBC", "okular");
    result.expect("written");
    assert_eq!(read(&folder)["open"][0]["types"], json!(["Äbc"]));
}

#[test]
fn a_check_gives_the_refusals_of_the_write_and_changes_nothing() {
    let folder = tempfile::tempdir().expect("folder");
    let file = folder.path().join("settings.json");
    fs::write(&file, r#"{"version":2}"#).expect("write");

    check_open_rule(&file, "pdf", "okular", &[]).expect("would go through");
    assert_eq!(fs::read_to_string(&file).expect("read"), r#"{"version":2}"#);

    assert!(check_open_rule(&file, "pdf", "xdg-open", &[]).is_err());
    assert!(check_open_rule(&file, "a.b", "okular", &[]).is_err());
    fs::write(&file, "not json").expect("write");
    assert_eq!(
        check_open_rule(&file, "pdf", "okular", &[])
            .expect_err("invalid")
            .kind(),
        ErrorKind::InvalidInput
    );
    assert_eq!(fs::read_to_string(&file).expect("read"), "not json");
}
