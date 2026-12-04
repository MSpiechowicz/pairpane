//! The turned-on plugins in the state file: what is kept, what goes, and that they survive a save and a load.

use pretty_assertions::assert_eq;
use serde_json::json;

use super::tests::state;
use super::*;
use crate::model::{PluginRef, Preferences};
use crate::plugins::MAX_PLUGINS;

fn hash(digit: char) -> String {
    digit.to_string().repeat(64)
}

fn turned_on(id: &str, digit: char) -> PluginRef {
    PluginRef {
        id: id.to_owned(),
        hash: hash(digit),
    }
}

fn read(plugins: serde_json::Value) -> Vec<PluginRef> {
    serde_json::from_value::<Preferences>(json!({ "plugins": plugins }))
        .expect("preferences are always readable")
        .plugins
}

/// The plugins that come back from saving `plugins` in the preferences of a state file and loading it again.
fn saved_and_loaded(plugins: Vec<PluginRef>) -> Vec<PluginRef> {
    let folder = tempfile::tempdir().expect("a folder");
    let file = folder.path().join("state.json");
    let preferences = Preferences {
        plugins,
        ..Preferences::default()
    };
    save(
        &file,
        SavedState {
            preferences: Some(preferences),
            ..state()
        },
    )
    .expect("saved");

    load(&file).expect("loaded").preferences.expect("preferences").plugins
}

#[test]
fn the_turned_on_plugins_survive_a_save_and_a_load_in_their_order() {
    let plugins = vec![turned_on("width", 'a'), turned_on("age-2", 'b')];

    assert_eq!(saved_and_loaded(plugins.clone()), plugins);
}

#[test]
fn a_file_from_before_plugins_or_with_anything_but_a_list_has_none() {
    assert_eq!(
        serde_json::from_str::<Preferences>(r#"{"showHidden": true}"#)
            .expect("read")
            .plugins,
        Vec::new()
    );

    for value in [
        json!(null),
        json!("width"),
        json!(7),
        json!(true),
        json!({ "id": "a", "hash": hash('a') }),
    ] {
        assert_eq!(read(value.clone()), Vec::new(), "{value}");
    }
}

#[test]
fn an_entry_that_is_not_a_well_formed_id_and_hash_goes_and_the_others_stay() {
    let kept = json!({ "id": "good-1", "hash": hash('0') });
    let entries = json!([
        { "id": "Upper", "hash": hash('a') },
        { "id": "-dash", "hash": hash('a') },
        { "id": "", "hash": hash('a') },
        { "id": "a".repeat(33), "hash": hash('a') },
        { "id": "under_score", "hash": hash('a') },
        { "id": "short-hash", "hash": "abc" },
        { "id": "upper-hash", "hash": "A".repeat(64) },
        { "id": "not-hex", "hash": "g".repeat(64) },
        { "id": "no-hash" },
        { "id": 3, "hash": hash('a') },
        "width",
        null,
        kept,
    ]);

    assert_eq!(read(entries), vec![turned_on("good-1", '0')]);
}

#[test]
fn an_id_is_turned_on_once_with_its_first_hash_and_no_more_than_the_cap_are_kept() {
    let twice = json!([
        { "id": "width", "hash": hash('a') },
        { "id": "width", "hash": hash('b') },
        { "id": "age", "hash": hash('c') },
    ]);
    assert_eq!(read(twice), vec![turned_on("width", 'a'), turned_on("age", 'c')]);

    let many: Vec<_> = (0..MAX_PLUGINS + 8)
        .map(|n| json!({ "id": format!("plugin-{n}"), "hash": hash('a') }))
        .collect();
    let kept = read(json!(many));

    assert_eq!(kept.len(), MAX_PLUGINS);
    assert_eq!(kept[0].id, "plugin-0");
}

#[test]
fn what_the_page_sends_to_be_saved_is_cleaned_as_well() {
    let sent = vec![turned_on("ok", 'a'), turned_on("Bad Id", 'a'), turned_on("ok", 'b')];

    assert_eq!(saved_and_loaded(sent), vec![turned_on("ok", 'a')]);
}
