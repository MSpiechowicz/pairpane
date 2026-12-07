//! The type of a file from its extension, by the `globs2` files of shared-mime-info. Only the name is looked at: the file
//! is never opened.

use super::dirs::Dirs;
use super::read_text;
use super::trust::Trust;

/// The biggest file of the `mime` folders read (the system's `globs2` is a few hundred kilobytes).
const MAX_GLOBS: u64 = 8 * 1024 * 1024;

/// The most types one extension stands for with the types they are kinds of.
const MAX_TYPES: usize = 64;

/// The types of an extension.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Types {
    /// From every file of the `mime` folders, the user's too, and those of `trusted`: what to list.
    pub all: Vec<String>,
    /// From the files the system owns alone: what an application may be trusted for. Never for a name whose extension is not
    /// ASCII, which only the ASCII-case rules above are made for.
    pub trusted: Vec<String>,
    /// The types of `trusted` the extension stands for itself, before the aliases and the kinds they are of.
    pub trusted_base: Vec<String>,
}

/// The types the extension `extension` (any case) stands for: by the `globs2` files, those of the highest weight, in the
/// order they were found (several can share it), then the types they are aliases or kinds of (`aliases`, `subclasses`, and
/// `text/plain` for every `text/` type). Only simple globs, `*.ext`, are used. Nothing for a name the files do not know.
pub(super) fn types_of(dirs: &Dirs, trust: &dyn Trust, extension: &str) -> Types {
    let files = |name: &str, only_system: bool| -> Vec<String> {
        dirs.mime_files(name)
            .iter()
            .filter(|file| !only_system || trust.is_system(file))
            .filter_map(|file| read_text(file, MAX_GLOBS))
            .collect()
    };
    // The base types, and with the types they are aliases or kinds of.
    let types = |only_system: bool| {
        let globs = files("globs2", only_system);
        let base = types_in(globs.iter().map(String::as_str), extension);
        let aliases = pairs(&files("aliases", only_system));
        let subclasses = pairs(&files("subclasses", only_system));

        (base.clone(), expand(base, &aliases, &subclasses))
    };

    let (trusted_base, trusted) = if extension.is_ascii() {
        types(true)
    } else {
        (Vec::new(), Vec::new())
    };
    let mut all = types(false).1;
    for kind in &trusted {
        if !all.contains(kind) {
            all.push(kind.clone());
        }
    }

    Types {
        all,
        trusted,
        trusted_base,
    }
}

fn types_in<'a>(texts: impl Iterator<Item = &'a str>, extension: &str) -> Vec<String> {
    let extension = extension.to_ascii_lowercase();
    let mut best: Option<u32> = None;
    let mut types: Vec<String> = Vec::new();

    for line in texts.flat_map(str::lines) {
        let Some((weight, kind)) = glob_line(line, &extension) else {
            continue;
        };

        if best.is_none_or(|best| weight > best) {
            best = Some(weight);
            types.clear();
        }

        if best == Some(weight) && !types.iter().any(|known| known == kind) {
            types.push(kind.to_owned());
        }
    }

    types
}

/// The `first second` lines of an `aliases` or `subclasses` file.
fn pairs(texts: &[String]) -> Vec<(String, String)> {
    texts
        .iter()
        .flat_map(|text| text.lines())
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| {
            let mut words = line.split_whitespace();

            Some((words.next()?.to_owned(), words.next()?.to_owned()))
        })
        .collect()
}

/// `types` and what each is an alias of (or has as an alias) or a kind of, over and over. Never the type of every file,
/// `application/octet-stream`.
fn expand(mut types: Vec<String>, aliases: &[(String, String)], subclasses: &[(String, String)]) -> Vec<String> {
    let mut at = 0;

    while at < types.len() {
        let kind = types[at].clone();
        at += 1;

        let mut related: Vec<&str> = Vec::new();
        for (alias, of) in aliases {
            if *alias == kind {
                related.push(of);
            } else if *of == kind {
                related.push(alias);
            }
        }
        related.extend(
            subclasses
                .iter()
                .filter(|(child, _)| *child == kind)
                .map(|(_, parent)| parent.as_str()),
        );
        if kind.starts_with("text/") {
            related.push("text/plain");
        }

        for related in related {
            if types.len() < MAX_TYPES
                && related != "application/octet-stream"
                && !types.iter().any(|known| known == related)
            {
                types.push(related.to_owned());
            }
        }
    }

    types
}

/// The weight and the type of a line `weight:type:glob[:flags]` whose glob is `*.` and `extension` (lower case).
fn glob_line<'a>(line: &'a str, extension: &str) -> Option<(u32, &'a str)> {
    if line.starts_with('#') {
        return None;
    }

    let mut parts = line.split(':');
    let weight = parts.next()?.trim().parse().ok()?;
    let kind = parts.next()?.trim();
    let ext = parts.next()?.trim().strip_prefix("*.")?;

    let simple = !ext.is_empty() && !ext.contains(['*', '?', '[', ']', '\\', '.', '/']);
    (simple && !kind.is_empty() && ext.to_ascii_lowercase() == extension).then_some((weight, kind))
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;

    const GLOBS: &str = "# This file was automatically generated\n\
        50:application/json:*.json\n\
        50:application/pdf:*.pdf\n\
        50:image/jpeg:*.jpg\n\
        30:image/x-lower:*.jpg\n\
        50:application/x-one:*.dup\n\
        50:application/x-two:*.dup\n\
        50:application/x-tar-gz:*.tar.gz\n\
        50:text/x-makefile:Makefile\n\
        50:text/x-glob:*.a?b\n\
        10:text/plain:*.txt:cs\n\
        broken line\n\
        x:text/plain:*.bad\n";

    fn types(text: &str, extension: &str) -> Vec<String> {
        types_in(std::iter::once(text), extension)
    }

    /// Trusts what is under `root`.
    struct Under(PathBuf);

    impl Trust for Under {
        fn is_system(&self, path: &Path) -> bool {
            path.starts_with(&self.0)
        }
    }

    #[test]
    fn an_extension_gives_its_type_in_any_case_and_a_flag_is_ignored() {
        assert_eq!(types(GLOBS, "json"), ["application/json"]);
        assert_eq!(types(GLOBS, "PDF"), ["application/pdf"]);
        assert_eq!(types(GLOBS, "txt"), ["text/plain"]);
    }

    #[test]
    fn the_highest_weight_wins_and_types_of_the_same_weight_are_all_kept() {
        assert_eq!(types(GLOBS, "jpg"), ["image/jpeg"]);
        assert_eq!(types(GLOBS, "dup"), ["application/x-one", "application/x-two"]);
    }

    #[test]
    fn only_simple_globs_count_and_unknown_or_broken_lines_give_nothing() {
        for extension in ["gz", "tar.gz", "a?b", "bad", "Makefile", "nothing", ""] {
            assert!(types(GLOBS, extension).is_empty(), "{extension}");
        }
    }

    #[test]
    fn aliases_and_the_types_a_type_is_a_kind_of_are_added_but_never_octet_stream() {
        let aliases = [("text/x-md".to_owned(), "text/markdown".to_owned())];
        let subclasses = [
            ("application/json".to_owned(), "application/javascript".to_owned()),
            (
                "application/javascript".to_owned(),
                "application/octet-stream".to_owned(),
            ),
            ("application/javascript".to_owned(), "text/x-script".to_owned()),
        ];

        assert_eq!(
            expand(vec!["application/json".to_owned()], &aliases, &subclasses),
            [
                "application/json",
                "application/javascript",
                "text/x-script",
                "text/plain"
            ]
        );
        assert_eq!(
            expand(vec!["text/markdown".to_owned()], &aliases, &subclasses),
            ["text/markdown", "text/x-md", "text/plain"]
        );
    }

    #[test]
    fn the_user_files_are_read_for_the_list_but_only_the_systems_make_a_type_trusted() {
        let folder = tempfile::tempdir().expect("folder");
        let write = |path: &str, text: &str| {
            let file = folder.path().join(path);
            std::fs::create_dir_all(file.parent().expect("folder")).expect("make");
            std::fs::write(file, text).expect("write");
        };
        write("system/mime/globs2", "50:text/x-system:*.foo\n");
        write("system/mime/subclasses", "text/x-system application/x-parent\n");
        write("user/mime/globs2", "60:text/x-user:*.foo\n");
        write("user/mime/aliases", "text/x-user text/x-user-alias\n");
        let dirs = Dirs {
            data: vec![folder.path().join("user"), folder.path().join("system")],
            ..Dirs::default()
        };

        let found = types_of(&dirs, &Under(folder.path().join("system")), "foo");

        assert_eq!(found.trusted, ["text/x-system", "application/x-parent", "text/plain"]);
        assert_eq!(&found.all[..2], ["text/x-user", "text/x-user-alias"]);
        assert!(found.all.contains(&"text/x-system".to_owned()), "{:?}", found.all);
    }
}
