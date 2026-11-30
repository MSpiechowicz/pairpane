//! The files the built-in editor has opened as text in this run.
//!
//! A save is only for a file that `edit_open` (or `remote_edit_open`) gave the page as text: the page cannot use `edit_save`
//! to write a file it never opened in the editor (it is not the whole defence, see the header of the parent module). The files
//! are kept by where they are (on this computer: the folder resolved on disk, the name as it is; on a server: the site and the
//! path as text), each with what the save needs to know of it, up to [`MAX_OPENED`]; past that the oldest is forgotten, and a
//! save of it is refused until it is opened again.

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::hash::Hash;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

/// The most files remembered.
const MAX_OPENED: usize = 4096;

struct Files<K, V> {
    map: HashMap<K, V>,
    /// Oldest first.
    order: VecDeque<K>,
}

impl<K, V> Default for Files<K, V> {
    fn default() -> Self {
        Self {
            map: HashMap::new(),
            order: VecDeque::new(),
        }
    }
}

/// The files opened as text, which a save may write, each with a value `V` (nothing, for a file on this computer).
pub(super) struct Opened<K = PathBuf, V = ()> {
    files: Mutex<Files<K, V>>,
}

impl<K, V> Default for Opened<K, V> {
    fn default() -> Self {
        Self {
            files: Mutex::default(),
        }
    }
}

/// Where the file `name` of `folder` is, to be told again later: the folder with its links resolved (so a link to it is the
/// same place) and the name, which is not looked at, so that a file that is gone has a key too. `None` when the folder
/// cannot be resolved.
pub(super) fn key(folder: &Path, name: &str) -> Option<PathBuf> {
    fs::canonicalize(folder).ok().map(|folder| folder.join(name))
}

impl<K: Eq + Hash + Clone, V: Clone> Opened<K, V> {
    /// Remembers `file` as opened with `value`: the newest, and the oldest is forgotten when there are too many.
    pub(super) fn remember(&self, file: K, value: V) {
        let mut files = self.files.lock().unwrap_or_else(PoisonError::into_inner);

        if files.map.insert(file.clone(), value).is_some() {
            files.order.retain(|kept| *kept != file);
        }
        files.order.push_back(file);

        while files.order.len() > MAX_OPENED {
            if let Some(oldest) = files.order.pop_front() {
                files.map.remove(&oldest);
            }
        }
    }

    /// Forgets `file`, which was opened again and is not a file that may be saved any more (a save of it is refused until it
    /// is opened as text again). A file that is not remembered is left alone.
    pub(super) fn forget(&self, file: &K) {
        let mut files = self.files.lock().unwrap_or_else(PoisonError::into_inner);

        if files.map.remove(file).is_some() {
            files.order.retain(|kept| kept != file);
        }
    }

    /// Whether `file` was opened as text in this run (and is still remembered).
    pub(super) fn contains(&self, file: &K) -> bool {
        self.get(file).is_some()
    }

    /// What `file` was remembered with, if it was opened as text in this run (and is still remembered).
    pub(super) fn get(&self, file: &K) -> Option<V> {
        self.files
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .map
            .get(file)
            .cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(number: usize) -> PathBuf {
        PathBuf::from(format!("/folder/{number}.txt"))
    }

    #[test]
    fn only_what_was_remembered_is_there() {
        let opened = Opened::default();
        assert!(!opened.contains(&file(1)));

        opened.remember(file(1), ());

        assert!(opened.contains(&file(1)));
        assert!(!opened.contains(&file(2)));
    }

    #[test]
    fn the_oldest_is_forgotten_past_the_bound_and_one_opened_again_is_new() {
        let opened = Opened::default();
        opened.remember(file(0), ());
        opened.remember(file(1), ());
        // Opened again: it is the newest now, so file 1 is the oldest.
        opened.remember(file(0), ());
        for number in 2..MAX_OPENED {
            opened.remember(file(number), ());
        }
        assert!(
            opened.contains(&file(0)) && opened.contains(&file(1)),
            "the bound is not passed yet"
        );

        opened.remember(file(MAX_OPENED), ());

        assert!(!opened.contains(&file(1)), "the oldest went");
        assert!(opened.contains(&file(0)));
        assert!(opened.contains(&file(MAX_OPENED)));
        assert_eq!(opened.files.lock().expect("lock").map.len(), MAX_OPENED);
    }

    #[test]
    fn a_file_is_remembered_with_its_value_and_one_opened_again_has_the_new_value() {
        let opened: Opened<(u64, String), String> = Opened::default();
        let key = (1, "/data/a.txt".to_owned());
        assert_eq!(opened.get(&key), None);

        opened.remember(key.clone(), "/real".to_owned());
        opened.remember((2, "/data/a.txt".to_owned()), "/other".to_owned());
        assert_eq!(opened.get(&key).as_deref(), Some("/real"));

        opened.remember(key.clone(), "/moved".to_owned());
        assert_eq!(opened.get(&key).as_deref(), Some("/moved"));
        assert_eq!(opened.get(&(2, "/data/a.txt".to_owned())).as_deref(), Some("/other"));
        assert_eq!(opened.get(&(1, "/data/b.txt".to_owned())), None);
    }

    #[test]
    fn a_file_that_is_forgotten_is_not_there_and_does_not_take_a_place_of_the_bound() {
        let opened = Opened::default();
        opened.remember(file(0), ());
        opened.remember(file(1), ());

        opened.forget(&file(0));
        opened.forget(&file(7));

        assert!(!opened.contains(&file(0)));
        assert!(opened.contains(&file(1)));
        assert_eq!(opened.files.lock().expect("lock").order.len(), 1);
    }

    #[test]
    fn a_folder_that_is_not_there_has_no_key_and_a_file_that_is_gone_has_one() {
        let folder = tempfile::tempdir().expect("folder");

        assert_eq!(key(&folder.path().join("missing"), "a.txt"), None);

        let gone = key(folder.path(), "gone.txt").expect("a key");
        assert_eq!(gone, fs::canonicalize(folder.path()).expect("path").join("gone.txt"));
    }
}
