//! The one change of the settings file Pairpane makes besides creating it: a rule that opens the files of one type with a
//! program ("Open with", always). The file is the user's, so the rest of it stays as it is.

use std::io;
use std::path::Path;

use serde_json::{Map, Value, json};

use super::{MAX_SETTINGS, invalid, is_extension, load, program_problem, read_bytes};
use crate::atomic::{can_write, write_atomic};
use crate::view::refusal;

/// The version a file with open rules has.
const VERSION: u32 = 2;

/// Makes `program` with `args` the first rule of the settings file at `path`, for the files whose extension is
/// `extension` (any case; kept in ASCII lower case): the extension is taken from the types of every other rule (a rule left
/// with none is dropped), `version` is set to 2, and every other key stays. A missing file is made. A file that is not
/// valid settings is refused and left as it is, and so is a result that would not load (or exceed [`MAX_SETTINGS`]):
/// the new text is written to a temporary file, read back the way the settings are, and only then replaces the file,
/// which is a rename, so a crash leaves the old file or the new one.
///
/// The keys are kept, but the order of the keys of the objects is that of `serde_json`'s map: sorted, unless the build
/// keeps the order of the file.
pub fn add_open_rule(path: &Path, extension: &str, program: &str, args: &[String]) -> io::Result<()> {
    let text = prepared(path, extension, program, args)?;

    write_atomic(path, text.as_bytes(), |written| load(written).map(drop))
}

/// Whether [`add_open_rule`] with these would go through, as far as can be told before: the same refusals, and the file and
/// its folder can be written. Nothing is changed.
pub fn check_open_rule(path: &Path, extension: &str, program: &str, args: &[String]) -> io::Result<()> {
    prepared(path, extension, program, args)?;

    can_write(path)
}

/// The text of the settings file with the rule in it.
fn prepared(path: &Path, extension: &str, program: &str, args: &[String]) -> io::Result<String> {
    if !is_extension(extension) {
        return Err(refusal(io::ErrorKind::InvalidInput, "the type is not an extension"));
    }

    if let Some(problem) = program_problem(program) {
        return Err(refusal(io::ErrorKind::InvalidInput, problem));
    }

    // Matching is by ASCII case, so the type is made lower case the same way.
    let extension = extension.to_ascii_lowercase();
    let mut root = match read_bytes(path)? {
        Some(bytes) => {
            // The file must be settings as they are now: a file that is not valid is not written over.
            load(path)?;

            serde_json::from_slice::<Value>(&bytes).map_err(|_| invalid())?
        }
        None => json!({}),
    };
    let Some(settings) = root.as_object_mut() else {
        return Err(invalid());
    };

    let rules = open_rules(settings)?;
    rules.retain_mut(|rule| without_type(rule, &extension));
    rules.insert(
        0,
        json!({ "types": [extension], "program": program.trim(), "args": args }),
    );
    settings.insert("version".to_owned(), json!(VERSION));

    let mut text = serde_json::to_string_pretty(&root).map_err(|_| invalid())?;
    text.push('\n');
    if text.len() as u64 > MAX_SETTINGS {
        return Err(refusal(
            io::ErrorKind::InvalidInput,
            "the settings file would be too big",
        ));
    }

    Ok(text)
}

/// The `open` list of the settings, made when there is none.
fn open_rules(settings: &mut Map<String, Value>) -> io::Result<&mut Vec<Value>> {
    settings
        .entry("open")
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .ok_or_else(invalid)
}

/// Takes `extension` (any case) out of the types of `rule`; whether the rule is kept (it has types left, or it is not a
/// rule this can read, which is left for the check of the result).
fn without_type(rule: &mut Value, extension: &str) -> bool {
    let Some(types) = rule.get_mut("types").and_then(Value::as_array_mut) else {
        return true;
    };

    types.retain(|kind| !kind.as_str().is_some_and(|kind| kind.eq_ignore_ascii_case(extension)));

    !types.is_empty()
}
