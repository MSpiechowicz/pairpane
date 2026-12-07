//! `mimeapps.list`: which applications the user (or the system) opens a type with, adds to it or takes away from it. What
//! these files say only changes what is listed and which one is the default: it never makes an application trusted.

use std::collections::HashSet;
use std::path::PathBuf;

use super::desktop::list;
use super::read_text;

/// The biggest `mimeapps.list` read.
const MAX_LIST: u64 = 64 * 1024;

/// What the `mimeapps.list` files say about some types, the first file having the last word.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Preferences {
    /// The desktop file ids the types are opened with by default, the first one that is installed counting.
    pub default: Vec<String>,
    /// Ids that are associated with the types though their desktop files may not say so.
    pub added: Vec<String>,
    /// Ids that are not offered for the types, though their desktop files say so.
    pub removed: HashSet<String>,
}

/// The preferences of `files` (in the order of precedence) for the types `kinds`.
pub(super) fn preferences(files: &[PathBuf], kinds: &[String]) -> Preferences {
    let mut found = Preferences::default();

    for text in files.iter().filter_map(|file| read_text(file, MAX_LIST)) {
        let here = in_text(&text, kinds);

        for id in here.default {
            if !found.default.contains(&id) {
                found.default.push(id);
            }
        }

        // Taken away here, unless a file before this one added it.
        for id in here.removed {
            if !found.added.contains(&id) {
                found.removed.insert(id);
            }
        }

        for id in here.added {
            if !found.removed.contains(&id) && !found.added.contains(&id) {
                found.added.push(id);
            }
        }
    }

    found
}

/// What one `mimeapps.list` says about `kinds`, the ids of the first type first.
fn in_text(text: &str, kinds: &[String]) -> Preferences {
    let mut default: Vec<(usize, String)> = Vec::new();
    let mut added: Vec<(usize, String)> = Vec::new();
    let mut removed: Vec<(usize, String)> = Vec::new();
    let mut group: Option<&str> = None;

    for line in text.lines().map(str::trim) {
        if let Some(name) = line.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')) {
            group = Some(name);
        } else if !line.starts_with('#')
            && let Some((kind, ids)) = line.split_once('=')
            && let Some(rank) = kinds.iter().position(|known| known == kind.trim())
        {
            let into = match group {
                Some("Default Applications") => &mut default,
                Some("Added Associations") => &mut added,
                Some("Removed Associations") => &mut removed,
                _ => continue,
            };

            into.extend(list(ids).into_iter().map(|id| (rank, id)));
        }
    }

    let ranked = |mut ids: Vec<(usize, String)>| {
        ids.sort_by_key(|(rank, _)| *rank);

        ids.into_iter().map(|(_, id)| id)
    };

    Preferences {
        default: ranked(default).collect(),
        added: ranked(added).collect(),
        removed: ranked(removed).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = "[Added Associations]\ntext/plain=added.desktop;\n\n[Default Applications]\n# a comment\n\
        text/plain=zed.desktop;gedit.desktop;\napplication/pdf = okular.desktop\n\n[Removed Associations]\ntext/plain=gone.desktop;\n";

    fn kinds(kinds: &[&str]) -> Vec<String> {
        kinds.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn each_group_gives_its_ids_for_the_types_asked_in_order() {
        let found = in_text(LIST, &kinds(&["application/pdf", "text/plain"]));

        assert_eq!(found.default, ["okular.desktop", "zed.desktop", "gedit.desktop"]);
        assert_eq!(found.added, ["added.desktop"]);
        assert_eq!(found.removed, HashSet::from(["gone.desktop".to_owned()]));
    }

    #[test]
    fn an_unknown_type_gives_nothing() {
        assert_eq!(in_text(LIST, &kinds(&["image/png"])), Preferences::default());
    }

    #[test]
    fn an_earlier_file_beats_a_later_one() {
        let folder = tempfile::tempdir().expect("folder");
        let write = |name: &str, text: &str| {
            std::fs::write(folder.path().join(name), text).expect("write");

            folder.path().join(name)
        };
        let first = write(
            "first.list",
            "[Default Applications]\ntext/x=b.desktop\n[Added Associations]\ntext/x=c.desktop\n[Removed Associations]\ntext/x=a.desktop\n",
        );
        let second = write(
            "second.list",
            "[Default Applications]\ntext/x=a.desktop\n[Added Associations]\ntext/x=a.desktop;d.desktop\n[Removed Associations]\ntext/x=c.desktop\n",
        );

        let found = preferences(&[folder.path().join("missing"), first, second], &kinds(&["text/x"]));

        assert_eq!(found.default, ["b.desktop", "a.desktop"]);
        assert_eq!(
            found.added,
            ["c.desktop", "d.desktop"],
            "a was removed first, c was added first"
        );
        assert_eq!(found.removed, HashSet::from(["a.desktop".to_owned()]));
    }
}
