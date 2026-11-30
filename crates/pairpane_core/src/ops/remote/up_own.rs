//! What an upload has put on the server itself: a later item of the same job must never be put over it.
//!
//! A server may give two names of this computer (`A.txt` and `a.txt`) one name (a case-insensitive disk). The second item
//! then finds the file that the job placed a moment ago: asking the user whether to replace it would end with the first
//! item lost, and for a move with its original removed from this computer too. The server tells nothing of what a file
//! is (it has no identity to read), so what the job made is known by its path alone, folded the way the disks of servers
//! fold names (see `fold`). That only ever refuses: an unrelated `a.txt` that is there after the job placed `A.txt` is
//! refused too (on a server that tells the two apart), where a move that keeps both originals is the safe side, and is
//! accepted.

use std::collections::HashSet;
use std::io;

use unicode_normalization::UnicodeNormalization;

use crate::vfs::RemotePath;

use super::super::report::refusal;

/// The files and folders this job made on the server, by folded path.
#[derive(Default)]
pub(super) struct UpOwn {
    spelled: HashSet<String>,
}

impl UpOwn {
    /// Notes that the file or folder at `path` was made by this job.
    pub(super) fn add(&mut self, path: &RemotePath) {
        self.spelled.insert(fold(path));
    }

    /// Whether what exists at `path` is, or may be, something the job made.
    pub(super) fn holds(&self, path: &RemotePath) -> bool {
        self.spelled.contains(&fold(path))
    }
}

/// `path` as a server that does not tell names apart that look alike would spell it, so that two names it may take for one
/// are one here: each name is stripped of the characters that show nothing (see [`ignorable`]) and of the trailing dots and
/// spaces that Windows drops, composed (NFC, as a disk that folds `e` + accent into `é` does), and folded by case (lower,
/// upper, lower), until it no longer changes. Stricter than any one server: a match only ever refuses.
fn fold(path: &RemotePath) -> String {
    let names: Vec<String> = path.components().map(fold_name).collect();

    names.join("/")
}

/// The most rounds of [`fold_step`] a name is given: one ends a name that no round changes, and a few cover what one round
/// leaves for the next (a dot that was hidden by a character that shows nothing).
const MAX_ROUNDS: usize = 8;

fn fold_name(name: &str) -> String {
    let mut folded = fold_step(name);

    for _ in 0..MAX_ROUNDS {
        let next = fold_step(&folded);
        if next == folded {
            break;
        }

        folded = next;
    }

    folded
}

fn fold_step(name: &str) -> String {
    let shown: String = name.chars().filter(|&letter| !ignorable(letter)).collect();
    let composed: String = shown.trim_end_matches(['.', ' ']).nfc().collect();

    // Lower, upper, lower: what a disk that folds case takes for one letter is one here too (`ſ`/`s`, `ς`/`σ`, `µ`/`μ`,
    // `ı`/`i`, `ß`/`ẞ`/`ss`, `ﬁ`/`fi` and the like); the first lowering makes `ẞ` the `ß` that upper-cases to `SS`.
    composed.to_lowercase().to_uppercase().to_lowercase().nfc().collect()
}

/// Whether `letter` is one that shows nothing on its own (the Unicode default-ignorable code points: soft hyphen, joiners,
/// direction marks, variation selectors, tags and the like), which a disk or a screen may leave out of a name.
fn ignorable(letter: char) -> bool {
    matches!(
        letter,
        '\u{ad}'
            | '\u{34f}'
            | '\u{61c}'
            | '\u{115f}'..='\u{1160}'
            | '\u{17b4}'..='\u{17b5}'
            | '\u{180b}'..='\u{180f}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{3164}'
            | '\u{fe00}'..='\u{fe0f}'
            | '\u{feff}'
            | '\u{ffa0}'
            | '\u{1bca0}'..='\u{1bca3}'
            | '\u{1d173}'..='\u{1d17a}'
            | '\u{e0000}'..='\u{e0fff}'
    )
}

/// The error of an item whose name on the server is that of an item the job placed before.
pub(super) fn same_name() -> io::Error {
    refusal(
        io::ErrorKind::AlreadyExists,
        "two items here have the same name on the server",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(text: &str) -> RemotePath {
        RemotePath::new(text).expect("path")
    }

    #[test]
    fn what_was_made_is_known_by_its_folded_path() {
        let mut own = UpOwn::default();

        own.add(&path("/to/A.txt"));

        assert!(own.holds(&path("/to/A.txt")));
        assert!(own.holds(&path("/to/a.TXT")), "a server may not tell the two apart");
        assert!(!own.holds(&path("/to/b.txt")));
        assert!(!own.holds(&path("/other/a.txt")), "another folder");
    }

    #[test]
    fn names_a_disk_may_take_for_one_are_one() {
        let mut own = UpOwn::default();

        own.add(&path("/to/caf\u{e9}"));
        own.add(&path("/to/x/\u{3a3}\u{3a3}"));
        own.add(&path("/to/dir./y"));
        own.add(&path("/to/\u{17f}.txt"));

        assert!(own.holds(&path("/to/cafe\u{301}")), "composed and decomposed");
        assert!(own.holds(&path("/to/x/\u{3c3}\u{3c2}")), "a final sigma");
        assert!(own.holds(&path("/to/dir/y")), "a trailing dot");
        assert!(own.holds(&path("/to/dir. ./y")), "trailing dots and spaces");
        assert!(own.holds(&path("/to/S.txt")), "a long s");
        assert!(!own.holds(&path("/to/cafe")), "a different name");

        for (made, other) in [
            ("\u{b5}", "\u{3bc}"),
            ("\u{131}", "i"),
            ("\u{3d0}", "\u{3b2}"),
            ("\u{3d1}", "\u{3b8}"),
            ("\u{3d5}", "\u{3c6}"),
            ("\u{3f5}", "\u{3b5}"),
            ("\u{df}", "ss"),
            ("\u{fb01}", "fi"),
            ("\u{1e9e}", "ss"),
            ("\u{1e9e}", "\u{df}"),
            ("a\u{200d}b", "ab"),
            ("a.\u{200d}", "a"),
        ] {
            let mut own = UpOwn::default();
            own.add(&path(&format!("/to/{made}")));

            assert!(own.holds(&path(&format!("/to/{other}"))), "{made} and {other}");
        }
    }
}
