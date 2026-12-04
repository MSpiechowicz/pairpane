//! What the listing says of the two kinds of plugin (a column and a viewer), and that the one kind cannot be asked for the
//! other's work. The plugins are real components (`pairpane_plugins::testing`).

use pairpane_core::model::PluginInfo;
use pairpane_core::plugins::hash_of;
use tauri::async_runtime::block_on;

use super::tests::{Rig, echo, shown};
use super::viewer_tests::{rig_with_viewer, viewer};
use super::*;

fn by_file<'a>(plugins: &'a [PluginInfo], file: &str) -> &'a PluginInfo {
    plugins.iter().find(|plugin| plugin.file == file).expect("listed")
}

#[test]
fn a_viewer_is_listed_with_its_kind_and_extensions_and_no_column() {
    let rig = Rig::new();
    let bytes = viewer("view", &["png", "tar.gz"]);
    rig.put("view.wasm", &bytes);

    let list = rig.list();

    assert_eq!(
        list.plugins,
        vec![PluginInfo {
            id: "view".into(),
            hash: hash_of(&bytes),
            file: "view.wasm".into(),
            name: "View plugin".into(),
            version: "1.0".into(),
            kind: Some(PluginKind::Viewer),
            label: "View".into(),
            width: 0,
            head_bytes: 0,
            sort: PluginSortKind::None,
            extensions: vec!["png".into(), "tar.gz".into()],
            problem: None,
        }]
    );
}

#[test]
fn a_column_and_a_file_that_is_no_plugin_are_listed_as_they_are() {
    let rig = Rig::new();
    rig.put("echo.wasm", &echo("echo", 8));
    rig.put("garbage.wasm", b"this is not WebAssembly");

    let list = rig.list();

    let column = by_file(&list.plugins, "echo.wasm");
    assert_eq!(column.kind, Some(PluginKind::Column));
    assert_eq!((column.width, column.head_bytes), (100, 8));
    assert!(column.extensions.is_empty());
    let garbage = by_file(&list.plugins, "garbage.wasm");
    assert_eq!(garbage.kind, None);
    assert!(garbage.extensions.is_empty());
    assert!(garbage.problem.is_some());
}

#[test]
fn one_id_is_one_plugin_whatever_the_kinds_of_the_files_that_claim_it() {
    let rig = Rig::new();
    rig.put("a.wasm", &viewer("same", &["dat"]));
    rig.put("b.wasm", &echo("same", 0));
    rig.put("c.wasm", &viewer("other", &["dat"]));

    let list = rig.list();

    let problems: Vec<_> = list.plugins.iter().map(|plugin| plugin.problem.as_deref()).collect();
    assert_eq!(
        problems,
        vec![
            Some("two plugins have the id same; remove one"),
            Some("two plugins have the id same; remove one"),
            None
        ]
    );
    // The kind of each is still told, so that Settings can say what the file is.
    assert_eq!(list.plugins[0].kind, Some(PluginKind::Viewer));
    assert_eq!(list.plugins[1].kind, Some(PluginKind::Column));
}

#[test]
fn a_viewer_is_turned_on_like_a_column_and_is_kept_with_it() {
    let (rig, view) = rig_with_viewer();
    rig.put("echo.wasm", &echo("echo", 0));
    rig.list();
    let column = rig.turn_on("echo");

    let on = rig.enable(vec![view.clone(), column.clone()]);

    assert_eq!(on, vec![view, column]);
}

#[test]
fn a_viewer_is_not_asked_for_a_column() {
    let (rig, view) = rig_with_viewer();
    let path = rig.dir.path().to_string_lossy().into_owned();

    let refused = block_on(rig.plugins.value(path, vec!["a.dat".to_owned()], view));

    assert_eq!(
        shown(refused),
        (
            IpcErrorCode::InvalidInput,
            "the plugin does not add a column".to_owned()
        )
    );
}
