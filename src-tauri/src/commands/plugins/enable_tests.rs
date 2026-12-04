//! Turning plugins on: what is compiled and kept, that what runs is the file that was hashed, and that a listing and a
//! turning-on never undo each other. The plugins are real components (`pairpane_plugins::testing`).

use std::sync::Arc;

use pairpane_core::model::{PluginKind, PluginRef};
use pairpane_core::plugins::hash_of;
use pairpane_plugins::testing::{Desc, ECHO, component, module, plugin_bytes};

use super::lock;
use super::tests::{Rig, echo};

fn compiled(rig: &Rig) -> Vec<String> {
    let mut hashes: Vec<String> = lock(&rig.plugins.shared.choice).compiled.keys().cloned().collect();
    hashes.sort();

    hashes
}

fn reference(id: &str, bytes: &[u8]) -> PluginRef {
    PluginRef {
        id: id.to_owned(),
        hash: hash_of(bytes),
    }
}

#[test]
fn only_the_plugins_that_are_turned_on_are_kept_compiled() {
    let rig = Rig::new();
    rig.put("one.wasm", &echo("one", 0));
    rig.put("two.wasm", &echo("two", 0));

    rig.list();
    assert!(compiled(&rig).is_empty(), "described, and the code dropped");

    let one = rig.turn_on("one");
    assert_eq!(compiled(&rig), vec![one.hash.clone()]);

    let two = rig.turn_on("two");
    assert_eq!(compiled(&rig), vec![two.hash.clone()]);

    rig.enable(Vec::new());
    assert!(compiled(&rig).is_empty());
}

#[test]
fn a_listing_keeps_the_compiled_plugin_of_what_is_on_and_does_not_compile_it_again() {
    let rig = Rig::new();
    rig.put("one.wasm", &echo("one", 0));
    let one = rig.turn_on("one");
    let before = lock(&rig.plugins.shared.choice)
        .compiled
        .get(&one.hash)
        .cloned()
        .expect("compiled");

    rig.list();
    rig.list();

    let after = lock(&rig.plugins.shared.choice)
        .compiled
        .get(&one.hash)
        .cloned()
        .expect("compiled");
    assert!(Arc::ptr_eq(&before, &after));
    assert_eq!(
        rig.plugins
            .shared
            .running(&one, PluginKind::Column)
            .expect("runs")
            .info()
            .id,
        "one"
    );
}

#[test]
fn what_is_compiled_is_the_file_with_the_hash_that_was_asked_for() {
    let rig = Rig::new();
    rig.put("one.wasm", &echo("one", 0));
    let listed = rig.list();
    let wanted = PluginRef {
        id: "one".into(),
        hash: listed.plugins[0].hash.clone(),
    };

    // The file is another one by the time it is turned on: it is not, and nothing of it is compiled.
    rig.put("one.wasm", &echo("one", 8));

    assert!(rig.enable(vec![wanted]).is_empty());
    assert!(compiled(&rig).is_empty());
}

#[test]
fn a_listing_that_comes_while_a_plugin_is_being_turned_on_is_not_undone_by_it() {
    let rig = Rig::new();
    let first = echo("one", 0);
    rig.put("one.wasm", &first);
    rig.list();

    // The first half of turning on: compiled, not yet written.
    let prepared = rig.plugins.shared.prepare(vec![reference("one", &first)]);
    assert_eq!(prepared.len(), 1);

    // A listing finds a second file with the same id: neither may be turned on any more.
    rig.put(
        "two.wasm",
        &plugin_bytes(
            &Desc {
                id: "one".into(),
                version: "2".into(),
                ..Desc::default()
            },
            ECHO,
        ),
    );
    rig.list();

    assert!(rig.plugins.shared.commit(prepared).is_empty());
    let choice = lock(&rig.plugins.shared.choice);
    assert!(choice.enabled.is_empty());
    assert!(choice.compiled.is_empty());
}

#[test]
fn a_plugin_whose_file_went_while_it_was_being_turned_on_stays_off() {
    let rig = Rig::new();
    let bytes = echo("one", 0);
    rig.put("one.wasm", &bytes);
    rig.list();
    let prepared = rig.plugins.shared.prepare(vec![reference("one", &bytes)]);

    std::fs::remove_file(rig.folder().join("one.wasm")).expect("removed");
    rig.list();

    assert!(rig.plugins.shared.commit(prepared).is_empty());
    assert!(!rig.plugins.shared.is_on(&reference("one", &bytes)));
}

#[test]
fn a_plugin_that_is_not_listed_does_not_run_even_if_it_is_somehow_turned_on_and_compiled() {
    let rig = Rig::new();
    rig.put("one.wasm", &echo("one", 0));
    let one = rig.turn_on("one");
    assert!(rig.plugins.shared.running(&one, PluginKind::Column).is_ok());

    // Whatever got it here, the listing does not hold it: it does not run.
    lock(&rig.plugins.shared.choice).listed.clear();

    assert!(rig.plugins.shared.running(&one, PluginKind::Column).is_err());
    assert!(!rig.plugins.shared.is_on(&one));
}

#[test]
fn a_refusal_that_may_pass_is_shown_but_not_kept_and_one_that_is_a_fact_of_the_file_is() {
    let rig = Rig::new();
    let traps = component(&module(r#"(func (export "describe") (result i32) unreachable)"#, ECHO));
    rig.put("traps.wasm", &traps);
    rig.put("garbage.wasm", b"not WebAssembly");

    for _ in 0..2 {
        let list = rig.list();
        let by_file = |file: &str| list.plugins.iter().find(|plugin| plugin.file == file).expect("listed");

        assert_eq!(by_file("traps.wasm").problem.as_deref(), Some("the plugin failed"));
        assert_eq!(
            by_file("garbage.wasm").problem.as_deref(),
            Some("this file is not a Pairpane plugin")
        );
    }

    let known = lock(&rig.plugins.shared.known);
    assert!(!known.contains_key(&hash_of(&traps)), "tried again at the next listing");
    assert!(known.contains_key(&hash_of(b"not WebAssembly")));
}
