//! Extracting an archive that a plugin reads, through the engine: the job brings the plugin with its index, and a job
//! without it cannot read the data. Nothing of a plugin archive is written back.

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use pretty_assertions::assert_eq;
use tempfile::TempDir;

use crate::archive::plugin_fake::{ARCHIVE, Fake};
use crate::archive::{ArchivePlugin, Fingerprint, Input, build_index};
use crate::model::{ArchiveFormat, EntryKind, Outcome, SyncDirection, SyncFacts};

use super::add::check_changeable;
use super::add_tests::add;
use super::extract_tests::{dst, job, scene};
use super::testing::{Ended, Rig, task};
use super::{ArchiveJob, Refused, SyncLog, SyncPlan, SyncRoot, Task};

/// What the caller brings of the archive `x.fake` in `root/src` that `plugin` reads: its index, the state of the file, and
/// the plugin when `with_plugin`.
fn listed(root: &Path, plugin: &Arc<Fake>, with_plugin: bool) -> ArchiveJob {
    let path = root.join("src/x.fake");
    let file = fs::File::open(&path).expect("the archive");
    let reader: &dyn ArchivePlugin = plugin.as_ref();
    let input = Input {
        file: &file,
        path: Some(&path),
        plugin: Some(reader),
    };
    let index = build_index(ArchiveFormat::Plugin, &input, &AtomicBool::new(false), None).expect("an index");

    ArchiveJob {
        index: Some(Arc::new(index)),
        fingerprint: Some(Fingerprint::of(&path, &fs::metadata(&path).expect("metadata"))),
        password: None,
        plugin: with_plugin.then(|| Arc::clone(plugin) as Arc<dyn ArchivePlugin>),
    }
}

/// The extraction of `entries` of the archive `x.fake` that `plugin` reads (`Fake::new` when it is not given), with the
/// plugin in the job or not; the plugin lists nothing by the time the job runs when `changed`.
fn extracted(entries: &[&str], with_plugin: bool, changed: bool) -> (TempDir, Ended) {
    let root = scene("x.fake", ARCHIVE);
    let plugin = Arc::new(Fake::new());
    let source = listed(root.path(), &plugin, with_plugin);

    if changed {
        plugin.list(vec![]);
    }

    let ended = Rig::new().run(job(root.path(), "x.fake", "", entries, source));

    (root, ended)
}

/// The text the job failed with.
fn failure(ended: Ended) -> String {
    let Outcome::Failed { error } = ended.outcome else {
        panic!("the job fails: {:?}", ended.outcome);
    };

    error.message
}

#[test]
fn the_files_of_a_plugin_archive_are_written_from_the_data_the_plugin_gives_and_an_unsafe_name_is_left_out() {
    let (root, ended) = extracted(&[], true, false);

    assert_eq!(ended.outcome, Outcome::Done);
    assert_eq!(dst(&root), ["a.txt", "d/", "d/b.txt"]);
    assert_eq!(fs::read(root.path().join("dst/d/b.txt")).expect("file"), b"beta");
}

#[test]
fn a_folder_of_a_plugin_archive_can_be_extracted_alone() {
    let (root, ended) = extracted(&["d"], true, false);

    assert_eq!(ended.outcome, Outcome::Done);
    assert_eq!(dst(&root), ["d/", "d/b.txt"]);
}

#[test]
fn a_job_without_the_plugin_cannot_read_the_archive() {
    let (root, ended) = extracted(&[], false, false);

    assert_eq!(failure(ended), "this archive cannot be read here");
    assert!(!root.path().join("dst").exists());
}

#[test]
fn a_plugin_that_lists_the_archive_differently_writes_nothing() {
    let (root, ended) = extracted(&[], true, true);

    assert_eq!(
        failure(ended),
        "the plugin listed the archive differently; open it again"
    );
    assert!(!root.path().join("dst/a.txt").exists());
}

#[test]
fn a_plugin_archive_is_never_changed() {
    let root = scene("x.fake", ARCHIVE);
    let plugin = Arc::new(Fake::new());
    let index = listed(root.path(), &plugin, true).index.expect("an index");

    assert!(check_changeable(&index, "").is_err());
}

#[test]
fn jobs_are_equal_when_they_hold_the_same_plugin_and_say_only_that_it_is_there() {
    let plugin = Arc::new(Fake::new());
    let with = |plugin: &Arc<Fake>| ArchiveJob {
        plugin: Some(Arc::clone(plugin) as Arc<dyn ArchivePlugin>),
        ..ArchiveJob::default()
    };

    assert_eq!(with(&plugin), with(&plugin));
    assert_ne!(with(&plugin), with(&Arc::new(Fake::new())));
    assert_ne!(with(&plugin), ArchiveJob::default());
    assert!(format!("{:?}", with(&plugin)).contains("plugin: true"));
}

#[test]
fn nothing_is_synchronized_or_added_with_a_plugin_archive_on_either_side() {
    let root = scene("x.fake", ARCHIVE);
    let plugin = Arc::new(Fake::new());
    let archive = SyncRoot::Archive {
        name: "x.fake".to_owned(),
        inner: String::new(),
        source: listed(root.path(), &plugin, true),
    };
    let engine = Rig::new().engine;
    let sync = |left: &SyncRoot, right: &SyncRoot, direction: SyncDirection| {
        let facts = SyncFacts {
            kind: EntryKind::File,
            size: 5,
            modified: None,
        };

        engine.submit(task(
            &root.path().join("src"),
            &["a.txt"],
            &root.path().join("dst"),
            Task::Sync {
                left: left.clone(),
                right: right.clone(),
                plans: vec![SyncPlan {
                    direction,
                    source: facts,
                    target: None,
                }],
                removals: Vec::new(),
                permanent: false,
                log: SyncLog::default(),
            },
        ))
    };

    assert_eq!(
        sync(&archive, &SyncRoot::Folder, SyncDirection::ToRight).unwrap_err(),
        Refused::InvalidTask
    );
    assert_eq!(
        sync(&SyncRoot::Folder, &archive, SyncDirection::ToLeft).unwrap_err(),
        Refused::InvalidTask
    );
    assert_eq!(
        sync(&SyncRoot::Folder, &archive, SyncDirection::ToRight).unwrap_err(),
        Refused::InvalidTask
    );

    let added = engine.submit(add(
        root.path(),
        &["new.txt"],
        "x.fake",
        "",
        listed(root.path(), &plugin, true),
    ));
    assert_eq!(added.unwrap_err(), Refused::InvalidTask);
}
