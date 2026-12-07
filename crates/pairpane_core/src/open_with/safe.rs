//! Which types of file an application of the system may open without asking the user.
//!
//! An application of the system that opens a type is started at once only for data that is read, shown or played: a picture,
//! a sound, a film, a document. A type that is, or is a kind of, something that runs (a script, a program, a launcher, a game,
//! an add-on) is not among them, so that a file whose name only claims a type cannot make a viewer or an interpreter run it.

/// The types, and the families (a trailing `/`or `.`), of data an application of the system opens without asking.
const SAFE_TYPES: &[&str] = &[
    "image/",
    "audio/",
    "video/",
    "application/pdf",
    "application/vnd.oasis.opendocument.",
    "application/vnd.openxmlformats-officedocument.",
    "application/msword",
    "application/vnd.ms-excel",
    "application/vnd.ms-powerpoint",
    "application/rtf",
    "application/epub+zip",
    "text/plain",
    "text/markdown",
    "text/csv",
    "application/json",
];

/// Parts of the name of a type that runs code or installs it, wherever it stands in the family.
const RUNNING_MARKS: &[&str] = &[
    "script",
    "executable",
    "sharedlib",
    "x-desktop",
    "flatpak",
    "xpinstall",
    "msdownload",
    "ms-shortcut",
];

fn is_safe_family(kind: &str) -> bool {
    SAFE_TYPES.iter().any(|safe| {
        if safe.ends_with(['/', '.']) {
            kind.starts_with(safe)
        } else {
            kind == *safe
        }
    })
}

/// Whether the type is one that runs code, or installs it: a script, a program, a launcher, a game or an add-on.
fn runs_code(kind: &str) -> bool {
    RUNNING_MARKS.iter().any(|mark| kind.contains(mark))
        || (kind.starts_with("application/x-") && kind.ends_with("-game"))
}

/// Whether an application of the system that opens `expanded` (the types `base`, the ones a name stands for, and those they
/// are aliases or kinds of) may be started without asking: each of `base` is of a safe family and none of the types runs
/// code. Nothing is safe for a name no type is known for.
pub(super) fn is_safe(base: &[String], expanded: &[String]) -> bool {
    !base.is_empty()
        && base.iter().all(|kind| is_safe_family(kind))
        && !base.iter().chain(expanded).any(|kind| runs_code(kind))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn types(types: &[&str]) -> Vec<String> {
        types.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn data_families_are_safe() {
        for kind in [
            "image/png",
            "image/svg+xml",
            "audio/flac",
            "video/mp4",
            "application/pdf",
            "application/vnd.oasis.opendocument.text",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            "application/msword",
            "application/rtf",
            "application/epub+zip",
            "text/plain",
            "text/markdown",
            "text/csv",
            "application/json",
        ] {
            assert!(is_safe(&types(&[kind]), &types(&[kind, "text/plain"])), "{kind}");
        }
    }

    #[test]
    fn what_runs_code_or_is_of_no_known_family_is_not_safe() {
        for kind in [
            "application/x-shellscript",
            "text/x-python-script",
            "text/x-script.python",
            "application/javascript",
            "application/x-executable",
            "application/x-desktop",
            "application/x-love-game",
            "application/x-flatpak-ref",
            "application/x-xpinstall",
            "application/x-msdownload",
            "application/zip",
            "text/html",
            "application/postscript",
        ] {
            assert!(!is_safe(&types(&[kind]), &types(&[kind])), "{kind}");
        }

        assert!(!is_safe(&[], &[]), "no type is known");
    }

    #[test]
    fn a_data_type_that_is_a_kind_of_a_program_or_script_is_not_safe() {
        assert!(!is_safe(
            &types(&["image/x-odd"]),
            &types(&["image/x-odd", "application/x-executable"])
        ));
        assert!(!is_safe(
            &types(&["text/plain"]),
            &types(&["text/plain", "application/x-shellscript"])
        ));
        // A kind of a type that is only no family of data (the general `text/plain`) is no harm.
        assert!(is_safe(
            &types(&["application/json"]),
            &types(&["application/json", "text/plain"])
        ));
    }

    #[test]
    fn every_base_type_must_be_safe() {
        assert!(!is_safe(
            &types(&["image/png", "application/x-love-game"]),
            &types(&["image/png"])
        ));
    }
}
