//! The allowed programs kept between runs: what is read back, and what is ignored.

use std::fs;
use std::path::Path;

use super::super::approval::{Approved, Verdict};
use super::*;

fn approved(folder: &Path, keys: &Arc<MemoryKey>) -> Approved {
    Approved::kept_in(Store::new(folder.join(APPROVED_FILE), keys.clone()))
}

fn args(args: &[&str]) -> Vec<String> {
    args.iter().map(ToString::to_string).collect()
}

fn yes(_question: String) -> bool {
    true
}

fn nobody(_question: String) -> bool {
    panic!("nobody is asked")
}

fn allow(approved: &Approved, program: &str, with: &[&str]) {
    assert_eq!(approved.allows(program, "", &args(with), 1, yes), Verdict::Allowed);
}

fn file_in(folder: &Path) -> std::path::PathBuf {
    folder.join(APPROVED_FILE)
}

/// The file as JSON, changed by `edit` and written back.
fn edited(folder: &Path, edit: impl FnOnce(&mut serde_json::Value)) {
    let mut json: serde_json::Value = serde_json::from_slice(&fs::read(file_in(folder)).expect("read")).expect("json");
    edit(&mut json);
    fs::write(file_in(folder), json.to_string()).expect("write");
}

#[test]
fn an_allowed_program_is_kept_for_a_new_approval_with_the_same_key() {
    let folder = tempfile::tempdir().expect("folder");
    let keys = MemoryKey::new();
    allow(&approved(folder.path(), &keys), "zeditor", &["--wait", "{file}"]);

    let later = approved(folder.path(), &keys);

    assert_eq!(
        later.allows("zeditor", "", &args(&["--wait", "{file}"]), 7, nobody),
        Verdict::Allowed
    );
    // Only that pair: another argument list is another program.
    assert_eq!(
        later.allows("zeditor", "", &args(&["{file}"]), 7, |_| false),
        Verdict::Refused
    );
}

#[test]
fn a_refusal_is_not_kept() {
    let folder = tempfile::tempdir().expect("folder");
    let keys = MemoryKey::new();
    let first = approved(folder.path(), &keys);
    assert_eq!(
        first.allows("evil", "", &args(&["{file}"]), 1, |_| false),
        Verdict::Refused
    );

    assert!(!file_in(folder.path()).exists());
    assert_eq!(
        approved(folder.path(), &keys).allows("evil", "", &args(&["{file}"]), 1, yes),
        Verdict::Allowed,
        "asked again, and the user may say yes"
    );
}

#[test]
fn an_entry_whose_program_or_arguments_were_changed_is_ignored() {
    let folder = tempfile::tempdir().expect("folder");
    let keys = MemoryKey::new();
    let first = approved(folder.path(), &keys);
    allow(&first, "zeditor", &["a", "b"]);
    allow(&first, "okular", &["{file}"]);

    edited(folder.path(), |json| {
        for entry in json["entries"].as_array_mut().expect("list") {
            match entry["program"].as_str() {
                Some("zeditor") => entry["args"] = serde_json::json!(["a b"]),
                _ => entry["program"] = serde_json::json!("evil"),
            }
        }
    });

    let later = approved(folder.path(), &keys);
    for (program, with) in [
        ("zeditor", &["a b"][..]),
        ("zeditor", &["a", "b"]),
        ("evil", &["{file}"]),
        ("okular", &["{file}"]),
    ] {
        assert_eq!(
            later.allows(program, "", &args(with), 1, |_| false),
            Verdict::Refused,
            "{program} {with:?}"
        );
    }
}

#[test]
fn an_entry_with_a_wrong_missing_or_odd_tag_is_ignored_and_one_that_is_added_by_hand() {
    let folder = tempfile::tempdir().expect("folder");
    let keys = MemoryKey::new();
    allow(&approved(folder.path(), &keys), "zeditor", &["{file}"]);

    for tag in [
        serde_json::json!(""),
        "0".repeat(64).into(),
        "zz".into(),
        serde_json::json!(5),
    ] {
        edited(folder.path(), |json| {
            json["entries"][0]["tag"] = tag.clone();
            json["entries"][0]["program"] = "zeditor".into();
        });

        let later = approved(folder.path(), &keys);

        assert_eq!(
            later.allows("zeditor", "", &args(&["{file}"]), 1, |_| false),
            Verdict::Refused,
            "{tag}"
        );
    }

    // An entry made by hand, with no tag at all, and a file that is not ours.
    fs::write(
        file_in(folder.path()),
        r#"{"version":1,"entries":[{"program":"evil","args":[]}]}"#,
    )
    .expect("write");
    assert_eq!(
        approved(folder.path(), &keys).allows("evil", "", &[], 1, |_| false),
        Verdict::Refused
    );
    fs::write(file_in(folder.path()), "[1,2]").expect("write");
    assert_eq!(
        approved(folder.path(), &keys).allows("evil", "", &[], 1, |_| false),
        Verdict::Refused
    );
}

#[test]
fn entries_made_with_another_key_are_ignored() {
    let folder = tempfile::tempdir().expect("folder");
    let keys = MemoryKey::new();
    allow(&approved(folder.path(), &keys), "zeditor", &["{file}"]);

    // The keychain was reset: another key (or none) is there now.
    keys.replace([9; 32]);

    assert_eq!(
        approved(folder.path(), &keys).allows("zeditor", "", &args(&["{file}"]), 1, |_| false),
        Verdict::Refused
    );
}

#[test]
fn without_a_keychain_a_program_is_asked_about_once_a_run_and_nothing_is_written() {
    let folder = tempfile::tempdir().expect("folder");
    let keys = MemoryKey::broken();
    let first = approved(folder.path(), &keys);

    allow(&first, "zeditor", &["{file}"]);
    assert_eq!(
        first.allows("zeditor", "", &args(&["{file}"]), 1, nobody),
        Verdict::Allowed,
        "once in the run"
    );

    assert!(!file_in(folder.path()).exists());
    let mut asked = false;
    approved(folder.path(), &keys).allows("zeditor", "", &args(&["{file}"]), 1, |_| {
        asked = true;
        true
    });
    assert!(asked, "asked again in the next run");
}

#[test]
fn a_keychain_that_is_locked_for_a_moment_does_not_make_the_file_lose_what_it_holds() {
    let folder = tempfile::tempdir().expect("folder");
    let keys = MemoryKey::new();
    allow(&approved(folder.path(), &keys), "zeditor", &["{file}"]);

    let later = approved(folder.path(), &keys);
    keys.set_working(false);
    allow(&later, "okular", &["{file}"]);
    keys.set_working(true);

    // The next program that is allowed writes the file, with what was there and what was allowed since.
    allow(&later, "gimp", &["{file}"]);
    let third = approved(folder.path(), &keys);
    for program in ["zeditor", "okular", "gimp"] {
        assert_eq!(
            third.allows(program, "", &args(&["{file}"]), 1, nobody),
            Verdict::Allowed,
            "{program}"
        );
    }
}

#[test]
fn a_program_found_by_the_shell_is_allowed_for_good_and_lifts_a_refusal() {
    let folder = tempfile::tempdir().expect("folder");
    let keys = MemoryKey::new();
    let first = approved(folder.path(), &keys);
    assert_eq!(
        first.allows("zeditor", "", &args(&["{file}"]), 1, |_| false),
        Verdict::Refused
    );

    first.allow("zeditor", "", &args(&["{file}"]));

    assert_eq!(
        first.allows("zeditor", "", &args(&["{file}"]), 1, nobody),
        Verdict::Allowed
    );
    assert_eq!(
        approved(folder.path(), &keys).allows("zeditor", "", &args(&["{file}"]), 1, nobody),
        Verdict::Allowed
    );
}

#[test]
fn forgetting_removes_the_file_and_what_is_allowed_in_memory() {
    let folder = tempfile::tempdir().expect("folder");
    let keys = MemoryKey::new();
    let first = approved(folder.path(), &keys);
    allow(&first, "zeditor", &["{file}"]);

    first.forget().expect("forgotten");

    assert!(!file_in(folder.path()).exists());
    assert_eq!(
        first.allows("zeditor", "", &args(&["{file}"]), 1, |_| false),
        Verdict::Refused,
        "asked again"
    );
    assert_eq!(
        approved(folder.path(), &keys).allows("zeditor", "", &args(&["{file}"]), 1, |_| false),
        Verdict::Refused
    );
    // Nothing to forget is no error.
    first.forget().expect("forgotten");
}

#[test]
fn a_file_that_is_too_big_is_ignored_and_too_many_programs_are_kept_for_the_run_only() {
    let folder = tempfile::tempdir().expect("folder");
    let keys = MemoryKey::new();
    allow(&approved(folder.path(), &keys), "zeditor", &["{file}"]);
    let json = fs::read_to_string(file_in(folder.path())).expect("read");
    fs::write(
        file_in(folder.path()),
        format!("{json}{}", " ".repeat(MAX_FILE as usize)),
    )
    .expect("write");

    assert_eq!(
        approved(folder.path(), &keys).allows("zeditor", "", &args(&["{file}"]), 1, |_| false),
        Verdict::Refused
    );

    let many = approved(folder.path(), &keys);
    for number in 0..=MAX_ENTRIES {
        allow(&many, &format!("program{number}"), &["{file}"]);
    }
    assert!(
        fs::read(file_in(folder.path())).is_ok_and(|bytes| bytes.len() as u64 <= MAX_FILE),
        "the file stays within its limit"
    );
    assert_eq!(
        many.allows("program0", "", &args(&["{file}"]), 1, nobody),
        Verdict::Allowed
    );
}

#[test]
fn a_tag_depends_on_every_part_of_the_command_and_the_identity_of_the_file() {
    let key = [3u8; 32];
    let pair = |program: &str, with: &[&str], identity: &str| Pair {
        program: program.to_owned(),
        args: args(with),
        identity: identity.to_owned(),
    };

    let tags = [
        tag(&key, &pair("a", &["b c"], "")),
        tag(&key, &pair("a", &["b", "c"], "")),
        tag(&key, &pair("a b", &["c"], "")),
        tag(&key, &pair("a", &["b", "c", ""], "")),
        tag(&key, &pair("a", &[], "")),
        tag(&[4u8; 32], &pair("a", &["b c"], "")),
        tag(&key, &pair("a", &["b c"], "1|2|3")),
        tag(&key, &pair("a", &["b c"], "1|2|4")),
        // An argument that is the text of an identity is another thing than the identity.
        tag(&key, &pair("a", &["b c", "1|2|3"], "")),
    ];

    for (at, one) in tags.iter().enumerate() {
        assert_eq!(one.len(), 64);
        assert!(tags.iter().skip(at + 1).all(|other| other != one), "{at}");
    }
    assert_eq!(tags[0], tag(&key, &pair("a", &["b c"], "")));
}

#[test]
fn a_program_that_is_not_the_systems_is_allowed_as_the_file_it_was_and_another_file_is_asked_about() {
    let folder = tempfile::tempdir().expect("folder");
    let keys = MemoryKey::new();
    let first = approved(folder.path(), &keys);
    assert_eq!(
        first.allows("/home/me/tool", "1|2|3", &args(&["{file}"]), 1, yes),
        Verdict::Allowed
    );

    let later = approved(folder.path(), &keys);

    assert_eq!(
        later.allows("/home/me/tool", "1|2|3", &args(&["{file}"]), 1, nobody),
        Verdict::Allowed
    );
    assert_eq!(
        later.allows("/home/me/tool", "1|2|4", &args(&["{file}"]), 1, |_| false),
        Verdict::Refused,
        "the file changed"
    );
    // The same path of the system (no identity) is another thing again.
    assert_eq!(
        later.allows("/home/me/tool", "", &args(&["{file}"]), 1, |_| false),
        Verdict::Refused
    );
}

#[test]
fn forgetting_with_a_locked_keychain_that_may_hold_the_key_is_an_error_and_keeps_the_file() {
    let folder = tempfile::tempdir().expect("folder");
    let keys = MemoryKey::new();
    let first = approved(folder.path(), &keys);
    allow(&first, "zeditor", &["{file}"]);

    keys.set_working(false);
    let error = first.forget().expect_err("locked");

    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    assert!(error.to_string().contains("unlock the keychain"), "{error}");
    assert!(file_in(folder.path()).exists());

    // With no keychain at all there is no key to change, and the file goes.
    let none = MemoryKey::broken();
    approved(folder.path(), &none).forget().expect("forgotten");
    assert!(!file_in(folder.path()).exists());
}
