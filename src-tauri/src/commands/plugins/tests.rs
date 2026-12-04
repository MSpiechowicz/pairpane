//! What the listing of the plugins folder says, what can be turned on, and that nothing happens before it is asked. The plugins
//! are real components (`pairpane_plugins::testing`), so what is compiled and described here is what a plugin file is.

use std::fs;
use std::path::PathBuf;

use pairpane_core::model::{PluginInfo, PluginList, PluginRef, PluginSortKind};
use pairpane_core::plugins::{MAX_PLUGIN_BYTES, PLUGINS_FOLDER, TOO_BIG, hash_of};
use pairpane_plugins::testing::{Desc, ECHO, plugin_bytes};
use tauri::async_runtime::block_on;
use tempfile::TempDir;

use super::*;
use crate::commands::limit::Permit;

/// A config folder with a plugins folder in it that tests fill.
pub(in crate::commands) struct Rig {
    pub(in crate::commands) dir: TempDir,
    pub(in crate::commands) plugins: Plugins,
}

impl Rig {
    pub(in crate::commands) fn new() -> Self {
        let dir = tempfile::tempdir().expect("folder");
        let plugins = Plugins::new(Some(dir.path().join(PLUGINS_FOLDER)));

        Self { dir, plugins }
    }

    pub(in crate::commands) fn folder(&self) -> PathBuf {
        self.dir.path().join(PLUGINS_FOLDER)
    }

    /// Puts the file `file` with `bytes` in the plugins folder.
    pub(in crate::commands) fn put(&self, file: &str, bytes: &[u8]) {
        fs::create_dir_all(self.folder()).expect("folder");
        fs::write(self.folder().join(file), bytes).expect("file");
    }

    /// Turns on `wanted` (see `Shared::enable`).
    pub(in crate::commands) fn enable(&self, wanted: Vec<PluginRef>) -> Vec<PluginRef> {
        self.plugins.shared.enable(wanted)
    }

    pub(in crate::commands) fn list(&self) -> PluginList {
        block_on(self.plugins.list()).expect("a list")
    }

    /// Lists the folder and turns on the plugin `id` with the hash that was listed.
    pub(in crate::commands) fn turn_on(&self, id: &str) -> PluginRef {
        let listed = self.list();
        let found = listed
            .plugins
            .iter()
            .find(|plugin| plugin.id == id && plugin.problem.is_none())
            .expect("the plugin is listed");
        let plugin = PluginRef {
            id: id.to_owned(),
            hash: found.hash.clone(),
        };

        assert_eq!(self.enable(vec![plugin.clone()]), vec![plugin.clone()]);

        plugin
    }
}

/// The bytes of a test plugin with `id`, reading `head_bytes` of each file, that shows what it was handed.
pub(in crate::commands) fn echo(id: &str, head_bytes: u32) -> Vec<u8> {
    plugin_bytes(
        &Desc {
            id: id.to_owned(),
            head_bytes,
            ..Desc::default()
        },
        ECHO,
    )
}

/// The places of `cap` all taken.
pub(in crate::commands) fn fill(cap: &ThreadCap, max: usize) -> Vec<Permit> {
    (0..max).map(|_| cap.acquire(max).expect("a place")).collect()
}

/// The code and the text the page is told of a refusal.
pub(in crate::commands) fn shown<T>(result: CommandResult<T>) -> (IpcErrorCode, String) {
    let error = result.err().expect("a refusal");
    let json = serde_json::to_value(&error).expect("json");

    (error.code(), json["message"].as_str().expect("a text").to_owned())
}

fn ids(list: &PluginList) -> Vec<&str> {
    list.plugins.iter().map(|plugin| plugin.id.as_str()).collect()
}

#[test]
fn nothing_is_read_or_made_until_the_page_asks() {
    let rig = Rig::new();
    rig.put("echo.wasm", &echo("echo", 4));

    // The engine is not made by turning nothing on either.
    assert!(rig.enable(Vec::new()).is_empty());

    assert!(rig.plugins.shared.host.get().is_none());
    assert!(lock(&rig.plugins.shared.known).is_empty());
    assert!(lock(&rig.plugins.shared.choice).compiled.is_empty());
}

#[test]
fn a_missing_folder_is_an_empty_list() {
    let rig = Rig::new();

    let list = rig.list();

    assert!(list.available);
    assert!(list.plugins.is_empty());
    assert_eq!(list.note, None);
}

#[test]
fn a_system_without_a_config_folder_has_no_plugins_and_says_so() {
    let plugins = Plugins::new(None);

    let list = block_on(plugins.list()).expect("a list");

    assert!(!list.available);
    assert!(list.plugins.is_empty());
    assert_eq!(list.note.as_deref(), Some(NO_FOLDER));
}

#[test]
fn the_plugins_are_listed_in_the_order_of_their_files_with_what_they_say_about_themselves() {
    let rig = Rig::new();
    let first = plugin_bytes(
        &Desc {
            id: "first".into(),
            name: "First one".into(),
            version: "2.1".into(),
            label: "First".into(),
            width: 120,
            head_bytes: 0,
            sort: 2,
        },
        ECHO,
    );
    rig.put("b.wasm", &echo("second", 64));
    rig.put("a.wasm", &first);
    rig.put("notes.txt", b"not a plugin file at all");

    let list = rig.list();

    assert!(list.available);
    assert_eq!(list.note, None);
    assert_eq!(
        list.plugins,
        vec![
            PluginInfo {
                id: "first".into(),
                hash: hash_of(&first),
                file: "a.wasm".into(),
                name: "First one".into(),
                version: "2.1".into(),
                kind: Some(PluginKind::Column),
                label: "First".into(),
                width: 120,
                head_bytes: 0,
                sort: PluginSortKind::Text,
                extensions: Vec::new(),
                problem: None,
            },
            PluginInfo {
                id: "second".into(),
                hash: hash_of(&echo("second", 64)),
                file: "b.wasm".into(),
                name: "Echo plugin".into(),
                version: "1.0".into(),
                kind: Some(PluginKind::Column),
                label: "Echo".into(),
                width: 100,
                head_bytes: 64,
                sort: PluginSortKind::Number,
                extensions: Vec::new(),
                problem: None,
            },
        ]
    );
}

#[test]
fn a_file_that_is_no_plugin_is_listed_with_its_problem_and_can_never_be_turned_on() {
    let rig = Rig::new();
    rig.put("garbage.wasm", b"this is not WebAssembly");
    rig.put("good.wasm", &echo("good", 0));
    rig.put(
        "huge.wasm",
        &vec![0; usize::try_from(MAX_PLUGIN_BYTES).expect("fits") + 1],
    );

    let list = rig.list();

    let by_file = |file: &str| list.plugins.iter().find(|plugin| plugin.file == file).expect("listed");
    let garbage = by_file("garbage.wasm");
    assert_eq!(garbage.problem.as_deref(), Some("this file is not a Pairpane plugin"));
    assert_eq!((garbage.id.as_str(), garbage.hash.len()), ("", 64));
    let huge = by_file("huge.wasm");
    assert_eq!(huge.problem.as_deref(), Some(TOO_BIG));
    assert_eq!((huge.id.as_str(), huge.hash.as_str()), ("", ""));
    assert_eq!(by_file("good.wasm").problem, None);

    let wanted = list
        .plugins
        .iter()
        .map(|plugin| PluginRef {
            id: plugin.id.clone(),
            hash: plugin.hash.clone(),
        })
        .collect();
    let good = PluginRef {
        id: "good".into(),
        hash: hash_of(&echo("good", 0)),
    };
    assert_eq!(rig.enable(wanted), vec![good]);
}

#[test]
fn two_files_with_one_id_are_both_refused() {
    let rig = Rig::new();
    let old = plugin_bytes(
        &Desc {
            version: "1.0".into(),
            ..Desc::default()
        },
        ECHO,
    );
    let new = plugin_bytes(
        &Desc {
            version: "1.1".into(),
            ..Desc::default()
        },
        ECHO,
    );
    rig.put("echo.wasm", &old);
    rig.put("echo-copy.wasm", &new);
    rig.put("other.wasm", &echo("other", 0));

    let list = rig.list();

    let problems: Vec<_> = list.plugins.iter().map(|plugin| plugin.problem.as_deref()).collect();
    assert_eq!(
        problems,
        vec![
            Some("two plugins have the id echo; remove one"),
            Some("two plugins have the id echo; remove one"),
            None
        ]
    );
    let both = vec![
        PluginRef {
            id: "echo".into(),
            hash: hash_of(&old),
        },
        PluginRef {
            id: "echo".into(),
            hash: hash_of(&new),
        },
    ];
    assert!(rig.enable(both).is_empty());
}

#[test]
fn only_what_the_last_listing_found_with_the_same_hash_is_turned_on() {
    let rig = Rig::new();
    rig.put("echo.wasm", &echo("echo", 0));
    rig.put("one.wasm", &echo("one", 0));
    let echo_ref = PluginRef {
        id: "echo".into(),
        hash: hash_of(&echo("echo", 0)),
    };
    let one_ref = PluginRef {
        id: "one".into(),
        hash: hash_of(&echo("one", 0)),
    };

    // Nothing was listed yet.
    assert!(rig.enable(vec![echo_ref.clone()]).is_empty());

    rig.list();
    let stale = PluginRef {
        hash: hash_of(b"another file"),
        ..echo_ref.clone()
    };
    let unknown = PluginRef {
        id: "unknown".into(),
        hash: echo_ref.hash.clone(),
    };
    let malformed = PluginRef {
        id: "Echo!".into(),
        hash: "abc".into(),
    };

    let turned_on = rig.enable(vec![
        stale,
        one_ref.clone(),
        unknown,
        malformed,
        echo_ref.clone(),
        one_ref.clone(),
    ]);
    // One plugin for an id, the first one asked for: the stale `echo` is dropped and shuts out the right one after it.
    assert_eq!(turned_on, vec![one_ref.clone()]);

    // What is sent replaces what was turned on.
    assert_eq!(rig.enable(vec![echo_ref.clone()]), vec![echo_ref]);
    assert!(rig.enable(Vec::new()).is_empty());
}

#[test]
fn a_file_that_goes_or_changes_is_turned_off_by_the_next_listing() {
    let rig = Rig::new();
    rig.put("echo.wasm", &echo("echo", 0));
    rig.put("one.wasm", &echo("one", 0));
    let echo_ref = rig.turn_on("echo");
    let one_ref = rig.turn_on("one");
    assert_eq!(rig.enable(vec![echo_ref.clone(), one_ref.clone()]).len(), 2);

    fs::remove_file(rig.folder().join("one.wasm")).expect("removed");
    rig.put("echo.wasm", &echo("echo", 8));
    rig.list();

    let choice = lock(&rig.plugins.shared.choice);
    assert!(choice.enabled.is_empty());
    assert!(choice.compiled.is_empty());
    let known = lock(&rig.plugins.shared.known);
    assert!(!known.contains_key(&one_ref.hash));
    assert!(!known.contains_key(&echo_ref.hash));
}

#[test]
fn a_file_is_described_once_whatever_the_number_of_listings() {
    let rig = Rig::new();
    rig.put("echo.wasm", &echo("echo", 0));
    let hash = hash_of(&echo("echo", 0));

    rig.list();
    // What the next listing says of the same file is what was kept, not a new description.
    let mut sentinel = lock(&rig.plugins.shared.known)
        .get(&hash)
        .cloned()
        .expect("described")
        .expect("a plugin");
    sentinel.name = "Kept from before".to_owned();
    lock(&rig.plugins.shared.known).insert(hash, Ok(sentinel));

    assert_eq!(rig.list().plugins[0].name, "Kept from before");
}

#[test]
fn a_listing_that_finds_one_running_is_refused_as_busy() {
    let rig = Rig::new();
    let _taken = fill(&rig.plugins.shared.scans, SCAN_THREADS);

    let (code, _) = shown(block_on(rig.plugins.list()));

    assert_eq!(code, IpcErrorCode::Busy);
}

#[test]
fn a_folder_with_more_files_than_the_cap_is_listed_up_to_it_with_a_note() {
    let rig = Rig::new();
    for number in 0..=MAX_PLUGINS {
        rig.put(&format!("p{number:02}.wasm"), b"x");
    }

    let list = rig.list();

    assert_eq!(list.plugins.len(), MAX_PLUGINS);
    assert_eq!(list.plugins[0].file, "p00.wasm");
    assert_eq!(list.note.as_deref(), Some(CUT_SHORT));
}

#[test]
fn a_folder_with_exactly_the_cap_has_no_note() {
    let rig = Rig::new();
    for number in 0..MAX_PLUGINS {
        rig.put(&format!("p{number:02}.wasm"), b"x");
    }

    let list = rig.list();

    assert_eq!(list.plugins.len(), MAX_PLUGINS);
    assert_eq!(list.note, None);
    assert!(ids(&list).iter().all(|id| id.is_empty()));
}
