//! The plugins folder: which `.wasm` files are in it, what each one is (its hash), and what makes a plugin id and a
//! turned-on plugin well formed. Nothing here runs a plugin or even opens it as a module: the files are only read as
//! bytes, so this is plain file handling and holds no `unsafe` and no WebAssembly.
//!
//! # Scan
//!
//! [`scan`] goes through the regular files of the folder whose name ends in `.wasm` (in any case), in the order of their
//! names, at most [`MAX_PLUGINS`] of them, and hands them one at a time to the caller: a file is read when its turn comes
//! and its bytes are dropped when the caller is done with it, so no more than one plugin file (16 MiB at most) is held at
//! once, not all 32. The folder itself may be a link (the user may keep their plugins elsewhere), but
//! nothing inside it is followed: a link, a folder, a pipe or any other file that is not a regular one is not listed, and
//! each file is opened without following a link as its last component ([`open_regular`]). A folder that does not exist
//! has no plugins.
//!
//! A plugin file bigger than [`MAX_PLUGIN_BYTES`] is listed with a problem and no bytes, so it is never compiled, and its
//! hash is empty (a file of that size is not read to be hashed). A file that cannot be read is listed with a problem too,
//! so the user sees it instead of wondering where it went. The texts of the problems are fixed and hold no path.
//!
//! # What identifies a plugin
//!
//! The hash is the SHA-256 of the file ([`is_hash`]) and the id is the one the plugin gives itself ([`is_id`]). What the
//! user turned on is a list of [`PluginRef`]s, an id and the hash that was turned on, and [`clean_refs`] is what keeps
//! that list well formed whether it comes from the state file or from the page.
//!
//! # What a viewer plugin is for
//!
//! A viewer plugin declares the extensions of the files it shows (lowercase, without the dot, possibly with inner dots
//! as `tar.gz`). [`views_name`] is the rule that says whether a file name is one of them, and [`pick_by_extension`] picks
//! among the plugins that match; the page applies the same rules to offer a plugin, so they must agree. An archive plugin
//! declares extensions in the same way and is picked by the same rule.

use std::fs;
use std::io::{self, Read};
use std::path::Path;

use crate::model::{HashAlgorithm, PluginRef};
use crate::ops::Digester;
use crate::view::{Refusals, is_refusal, open_regular};

#[cfg(test)]
mod tests;

/// The folder of the plugins, inside the folder the app keeps its configuration in.
pub const PLUGINS_FOLDER: &str = "plugins";

/// The most plugin files listed, and the most plugins that can be turned on.
pub const MAX_PLUGINS: usize = 32;

/// The biggest plugin file, in bytes. A bigger one is listed with a problem and never read.
pub const MAX_PLUGIN_BYTES: u64 = 16 * 1024 * 1024;

/// The longest plugin id, in characters.
pub const MAX_ID_CHARS: usize = 32;

/// The length of a hash, in hex digits.
const HASH_CHARS: usize = 64;

/// What is said of a plugin file that is bigger than [`MAX_PLUGIN_BYTES`].
pub const TOO_BIG: &str = "the plugin file is too big";

/// What is said of a plugin file that cannot be read.
pub const UNREADABLE: &str = "the plugin file cannot be read";

/// What is said when a name is not a regular file. It is never shown: such a name is not listed.
const REFUSALS: Refusals = Refusals {
    link: "a plugin is a regular file, not a link",
    folder: "a plugin is a file, not a folder",
    other: "a plugin is a regular file only",
};

/// One plugin file of the plugins folder, read as bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginFile {
    /// The name of the file: one plain name.
    pub file: String,
    /// The SHA-256 of the file as lowercase hex. Empty when the file was not read (see `problem`).
    pub hash: String,
    /// The whole file. `None` when it was not read (see `problem`).
    pub bytes: Option<Vec<u8>>,
    /// Why the file was not read, as a fixed text without a path.
    pub problem: Option<&'static str>,
}

impl PluginFile {
    /// A file that was not read, for the reason `problem`.
    fn unread(file: String, problem: &'static str) -> Self {
        Self {
            file,
            hash: String::new(),
            bytes: None,
            problem: Some(problem),
        }
    }
}

/// Hands each plugin file of `folder` (see the module) to `each`, one at a time and in the order of the names; the file is
/// read just before and its bytes are gone when `each` returns. Only a folder that cannot be listed is an error; a file that
/// goes wrong is handed over with its problem, and one that vanished while the folder was read is left out.
pub fn scan(folder: &Path, mut each: impl FnMut(PluginFile)) -> io::Result<()> {
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };

    // A name that is not text cannot be shown or opened by name, and a plugin has no reason to have one.
    let mut names: Vec<String> = entries
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| is_wasm(name))
        .collect();
    names.sort();

    let mut handed = 0;
    for name in names {
        if handed == MAX_PLUGINS {
            break;
        }

        match read_file(folder, &name) {
            Ok(file) => each(file),
            // Not a regular file, or gone by now: not a plugin.
            Err(error) if is_refusal(&error) || error.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => each(PluginFile::unread(name, UNREADABLE)),
        }
        handed += 1;
    }

    Ok(())
}

fn is_wasm(name: &str) -> bool {
    Path::new(name)
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("wasm"))
}

/// The regular file `name` of `folder`, read whole unless it is too big (a link is not followed). The caller that
/// compiles a plugin compiles exactly these bytes, whose hash is the one in the result, and never reads the file again.
pub fn read_file(folder: &Path, name: &str) -> io::Result<PluginFile> {
    let (file, meta) = open_regular(folder, name, &REFUSALS)?;

    if meta.len() > MAX_PLUGIN_BYTES {
        return Ok(PluginFile::unread(name.to_owned(), TOO_BIG));
    }

    // A file that grows while it is read is held to the cap as well.
    let mut bytes = Vec::new();
    file.take(MAX_PLUGIN_BYTES + 1).read_to_end(&mut bytes)?;

    if bytes.len() as u64 > MAX_PLUGIN_BYTES {
        return Ok(PluginFile::unread(name.to_owned(), TOO_BIG));
    }

    Ok(PluginFile {
        file: name.to_owned(),
        hash: hash_of(&bytes),
        bytes: Some(bytes),
        problem: None,
    })
}

/// The SHA-256 of `bytes` as 64 lowercase hex digits: the hash a plugin is known by.
pub fn hash_of(bytes: &[u8]) -> String {
    let mut digester = Digester::new(HashAlgorithm::Sha256);
    digester.update(bytes);

    digester.finish()
}

/// Whether `text` is a well-formed plugin id: 1 to [`MAX_ID_CHARS`] characters of `a-z`, `0-9` and `-`, the first one
/// not a dash.
pub fn is_id(text: &str) -> bool {
    let mut chars = text.chars();
    let first_ok = chars
        .next()
        .is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit());

    first_ok
        && text.len() <= MAX_ID_CHARS
        && chars.all(|next| next.is_ascii_lowercase() || next.is_ascii_digit() || next == '-')
}

/// Whether `text` is a well-formed plugin hash: 64 lowercase hex digits.
pub fn is_hash(text: &str) -> bool {
    text.len() == HASH_CHARS
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// `refs` with what is malformed left out: an id or a hash that is not well formed ([`is_id`], [`is_hash`]), an id that
/// is already there (the first one stays), and everything past [`MAX_PLUGINS`].
pub fn clean_refs(refs: impl IntoIterator<Item = PluginRef>) -> Vec<PluginRef> {
    let mut kept: Vec<PluginRef> = Vec::new();

    for item in refs {
        if kept.len() == MAX_PLUGINS {
            break;
        }

        if is_id(&item.id) && is_hash(&item.hash) && kept.iter().all(|seen| seen.id != item.id) {
            kept.push(item);
        }
    }

    kept
}

/// How many bytes long the longest of `extensions` is that a file called `name` ends with, or 0 when it is none of them:
/// the name, in lowercase, ends with a dot and the extension, and something comes before that dot. So `A.PNG` has `png`,
/// `x.tar.gz` has `tar.gz` and `gz`, `..png` has `png`, but `.png` (a hidden file with no name before the dot) has none,
/// and an empty extension matches nothing. The page applies the same rule (`matchLength`), so the two must agree.
pub fn match_length(name: &str, extensions: &[String]) -> usize {
    let name = name.to_lowercase();

    extensions
        .iter()
        .filter(|extension| {
            !extension.is_empty()
                && name
                    .strip_suffix(extension.as_str())
                    .and_then(|stem| stem.strip_suffix('.'))
                    .is_some_and(|stem| !stem.is_empty())
        })
        .map(|extension| extension.len())
        .max()
        .unwrap_or(0)
}

/// Whether a plugin that declares `extensions` is for a file called `name` (see [`match_length`]).
pub fn views_name(name: &str, extensions: &[String]) -> bool {
    match_length(name, extensions) > 0
}

/// The candidate for a file called `name`: the one with the longest matching extension, and of equal matches the one with
/// the lowest id (in byte order, so `B` comes before `a`). `of` says a candidate's id and extensions. `None` when no
/// candidate matches. The page picks a viewer by the same rule (`pickViewer`).
pub fn pick_by_extension<T>(
    candidates: impl IntoIterator<Item = T>,
    name: &str,
    of: impl for<'t> Fn(&'t T) -> (&'t str, &'t [String]),
) -> Option<T> {
    let mut best: Option<(T, usize)> = None;

    for candidate in candidates {
        let (id, extensions) = of(&candidate);
        let matched = match_length(name, extensions);

        if matched == 0 {
            continue;
        }

        let better = best
            .as_ref()
            .is_none_or(|(held, length)| matched > *length || (matched == *length && id < of(held).0));

        if better {
            best = Some((candidate, matched));
        }
    }

    best.map(|(candidate, _)| candidate)
}
