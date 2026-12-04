//! Archives that a plugin reads, as the shared archive code sees them: what an archive is made of by name, the index that
//! is kept and when it is dropped, and what is refused when the plugin is not there. The plugins are real components
//! (`pairpane_plugins::testing`, see `plugins/archive_tests.rs`).

use pairpane_core::archive::EntryType;
use pairpane_core::view::is_refusal;
use pairpane_plugins::testing::{ARCHIVE, ArchiveDesc, archive_bytes};

use super::fixtures::archive_in_folder;
use super::*;
use crate::commands::plugins::archive_tests::{reader, rig_with_reader};
use crate::commands::plugins::tests::Rig;

/// The archive `pack.ark` whose content makes the test plugin list `a.txt`, `d/` and `d/b.txt` ("123").
fn pack() -> (tempfile::TempDir, Target) {
    let (folder, path) = archive_in_folder("pack.ark", b"a123");

    (folder, Target::parse(path).expect("valid"))
}

fn refused<T>(result: io::Result<T>) -> String {
    let error = result.err().expect("a refusal");
    assert!(is_refusal(&error), "{error}");

    error.to_string()
}

#[test]
fn with_no_plugin_turned_on_the_archive_is_not_one_and_no_engine_is_made() {
    let rig = Rig::new();
    rig.put("arc.wasm", &reader("arc", &["ark"]));
    let (_folder, target) = pack();

    for archives in [Archives::with_plugins(rig.plugins.clone()), Archives::default()] {
        let opened = archives.open(&target).expect("opened");

        assert!(opened.plugin.is_none());
        assert_eq!(
            refused(archives.format(&target, &opened)),
            "this is not an archive that can be opened"
        );
        let indexed = archives.index(&target, &opened, archives.stop(), None);
        assert_eq!(refused(indexed), "this is not an archive that can be opened");
    }
    assert!(!rig.plugins.host_built());
}

#[test]
fn an_archive_of_a_plugin_s_extension_is_listed_through_the_plugin_and_the_index_is_kept() {
    let (rig, plugin, archives) = rig_with_reader();
    let (_folder, target) = pack();
    let opened = archives.open(&target).expect("opened");

    assert_eq!(
        archives.format(&target, &opened).expect("a format"),
        ArchiveFormat::Plugin
    );
    let index = archives
        .index(&target, &opened, archives.stop(), None)
        .expect("indexed");

    assert_eq!(index.format(), ArchiveFormat::Plugin);
    assert_eq!(index.plugin(), Some(&plugin));
    let listed: Vec<(&str, EntryType, u64)> = index
        .entries()
        .iter()
        .map(|entry| (entry.path.as_str(), entry.kind, entry.size))
        .collect();
    assert_eq!(
        listed,
        [
            ("a.txt", EntryType::File, 5),
            ("d", EntryType::Dir, 0),
            ("d/b.txt", EntryType::File, 3)
        ]
    );
    let again = archives.cached(&opened).expect("kept");
    assert!(Arc::ptr_eq(&index, &again));
    assert!(
        rig.plugins.host_built(),
        "the plugin was compiled when it was turned on"
    );
}

#[test]
fn a_built_in_format_is_read_by_its_own_code_even_when_a_plugin_declares_its_extension() {
    let rig = Rig::new();
    rig.put("arc.wasm", &reader("arc", &["tar", "ark"]));
    rig.turn_on("arc");
    let archives = Archives::with_plugins(rig.plugins.clone());
    let tar = super::fixtures::tar_of(&[super::fixtures::item("a.txt", b"hello")]);
    let (_folder, path) = archive_in_folder("pack.tar", &tar);
    let target = Target::parse(path).expect("valid");

    let opened = archives.open(&target).expect("opened");

    assert!(opened.plugin.is_none());
    assert_eq!(archives.format(&target, &opened).expect("a format"), ArchiveFormat::Tar);
}

#[test]
fn an_index_is_dropped_when_its_plugin_is_turned_off_and_the_archive_is_refused() {
    let (rig, _plugin, archives) = rig_with_reader();
    let (_folder, target) = pack();
    let opened = archives.open(&target).expect("opened");
    archives
        .index(&target, &opened, archives.stop(), None)
        .expect("indexed");
    assert!(archives.cached(&opened).is_some());

    assert!(rig.enable(Vec::new()).is_empty());

    let opened = archives.open(&target).expect("opened");
    assert!(archives.cached(&opened).is_none());
    assert!(
        archives.cache.get(&opened.fingerprint).is_none(),
        "dropped, not only left unused"
    );
    assert_eq!(
        refused(archives.index(&target, &opened, archives.stop(), None)),
        "this is not an archive that can be opened"
    );
}

#[test]
fn an_index_made_by_a_plugin_that_has_changed_is_dropped_and_made_again_by_the_new_one() {
    let (rig, first, archives) = rig_with_reader();
    let (_folder, target) = pack();
    let opened = archives.open(&target).expect("opened");
    let old = archives
        .index(&target, &opened, archives.stop(), None)
        .expect("indexed");

    let changed = archive_bytes(
        &ArchiveDesc {
            id: "arc".into(),
            version: "2.0".into(),
            extensions: vec!["ark".into()],
            ..ArchiveDesc::default()
        },
        ARCHIVE,
    );
    rig.put("arc.wasm", &changed);
    let second = rig.turn_on("arc");
    assert_ne!(first, second);

    let opened = archives.open(&target).expect("opened");
    assert!(
        archives.cached(&opened).is_none(),
        "the index of the old file is not used"
    );
    let index = archives
        .index(&target, &opened, archives.stop(), None)
        .expect("indexed");

    assert!(!Arc::ptr_eq(&old, &index));
    assert_eq!(index.plugin(), Some(&second));
}

#[test]
fn a_plugin_that_cannot_read_the_archive_fails_the_index_with_its_fixed_text() {
    let (_rig, _plugin, archives) = rig_with_reader();
    let (_folder, path) = archive_in_folder("pack.ark", b"n");
    let target = Target::parse(path).expect("valid");
    let opened = archives.open(&target).expect("opened");

    let error = archives
        .index(&target, &opened, archives.stop(), None)
        .expect_err("refused");

    let told = archive_error(&error);
    assert_eq!(told.message, "the plugin cannot read this archive");
    assert!(archives.cached(&opened).is_none(), "a failure is not kept");
}

#[test]
fn a_plugin_turned_off_while_the_archive_is_read_is_not_entered() {
    use pairpane_core::archive::ArchivePlugin;

    let (rig, _plugin, _archives) = rig_with_reader();
    let found = rig.plugins.archive_for("pack.ark").expect("chosen");

    // The file read turns the plugin off; `l` would loop in `entries` until its time ran out if the plugin were entered.
    let mut read = || {
        assert!(rig.enable(Vec::new()).is_empty());

        Ok(b"l".to_vec())
    };
    let started = found.open("pack.ark", &mut read, &std::sync::Arc::default());

    assert_eq!(refused(started), "the plugin is not enabled");
    assert!(!rig.plugins.archive_running(), "a refused session holds no place");
}

#[test]
fn a_session_ended_because_its_plugin_may_not_run_keeps_its_text_for_the_page() {
    let ended = pairpane_core::view::refusal(io::ErrorKind::PermissionDenied, "the plugin is not enabled");
    let error = archive_error(&ended);

    assert_eq!(error.code, IpcErrorCode::InvalidInput);
    assert_eq!(error.message, "the plugin is not enabled");

    let system = archive_error(&io::Error::from(io::ErrorKind::PermissionDenied));
    assert_eq!(system.message, "You do not have permission to open this archive.");
}

#[test]
fn the_app_exiting_while_the_archive_is_read_stops_the_session_before_the_plugin_runs() {
    use pairpane_core::archive::ArchivePlugin;

    let (rig, _plugin, _archives) = rig_with_reader();
    let found = rig.plugins.archive_for("pack.ark").expect("chosen");

    // `l` would loop in `entries` until its time ran out if the plugin were entered after the exit.
    let mut read = || {
        rig.plugins.shut_down();

        Ok(b"l".to_vec())
    };
    let error = found
        .open("pack.ark", &mut read, &std::sync::Arc::default())
        .err()
        .expect("stopped");

    assert_eq!(error.kind(), io::ErrorKind::Interrupted);
    assert!(!rig.plugins.archive_running(), "a stopped session holds no place");
}
