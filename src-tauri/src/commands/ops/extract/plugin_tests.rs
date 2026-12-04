//! `ops_extract` and `ops_add_to_archive` on an archive that a plugin reads: the entries are written into a folder by the
//! engine through the plugin, a plugin that is gone refuses before a job exists, and every write into such an archive is
//! refused. The plugin is a real component (`plugins/archive_tests.rs`): `a123` lists `a.txt` ("hello"), a folder `d` and
//! `d/b.txt` ("123").

use std::fs;

use pairpane_core::model::{OpKind, OpsEvent, Outcome};
use tauri::async_runtime::block_on;

use super::*;
use crate::commands::archives::fixtures::{archive_in_folder, path_text};
use crate::commands::ops::tests::{received, running, wait_for_end};
use crate::commands::plugins::archive_tests::rig_with_reader;
use crate::commands::plugins::tests::shown;
use crate::commands::testing::{folder_with, names};

fn extract_into(
    ops: &Ops,
    archives: &Archives,
    archive: &str,
    dir: &str,
    chosen: &[&str],
    to: &std::path::Path,
) -> CommandResult<JobId> {
    block_on(ops.extract(
        archives,
        archive.to_owned(),
        dir.to_owned(),
        names(chosen),
        path_text(to),
    ))
}

#[test]
fn a_plugin_archive_is_extracted_into_the_folder_through_the_plugin() {
    let (_rig, _plugin, archives) = rig_with_reader();
    let (_folder, archive) = archive_in_folder("pack.ark", b"a123");
    let (ops, out, events) = running();

    let id = extract_into(&ops, &archives, &archive, "", &[], out.path()).expect("accepted");

    assert_eq!(wait_for_end(&events), Outcome::Done);
    assert!(
        received(&events)
            .iter()
            .any(|event| matches!(event, OpsEvent::Added { job } if job.id == id && job.kind == OpKind::Extract))
    );
    assert_eq!(fs::read(out.path().join("a.txt")).expect("file"), b"hello");
    assert_eq!(fs::read(out.path().join("d").join("b.txt")).expect("file"), b"123");
}

#[test]
fn only_the_chosen_entries_of_a_folder_of_a_plugin_archive_are_extracted() {
    let (_rig, _plugin, archives) = rig_with_reader();
    let (_folder, archive) = archive_in_folder("pack.ark", b"a123");
    let (ops, out, events) = running();

    extract_into(&ops, &archives, &archive, "d", &["b.txt"], out.path()).expect("accepted");

    assert_eq!(wait_for_end(&events), Outcome::Done);
    assert_eq!(fs::read(out.path().join("b.txt")).expect("file"), b"123");
    assert!(!out.path().join("a.txt").exists());
}

#[test]
fn a_plugin_that_is_turned_off_refuses_the_extraction_before_a_job_exists() {
    let (rig, _plugin, archives) = rig_with_reader();
    let (_folder, archive) = archive_in_folder("pack.ark", b"a123");
    let (ops, out, events) = running();
    extract_into(&ops, &archives, &archive, "", &[], out.path()).expect("accepted");
    assert_eq!(wait_for_end(&events), Outcome::Done);

    assert!(rig.enable(Vec::new()).is_empty());
    let (ops, out, events) = running();
    let refused = extract_into(&ops, &archives, &archive, "", &[], out.path());

    let (_, text) = shown(refused);
    assert_eq!(text, "this is not an archive that can be opened");
    assert_eq!(received(&events).len(), 1, "only the snapshot: no job was added");
}

#[test]
fn nothing_can_be_added_to_an_archive_a_plugin_reads() {
    let (_rig, _plugin, archives) = rig_with_reader();
    let (_folder, archive) = archive_in_folder("pack.ark", b"a123");
    let (_files, from) = folder_with(&[("new.txt", b"new")]);
    let (ops, _out, events) = running();

    let refused = block_on(ops.add_to_archive(&archives, archive, String::new(), from, names(&["new.txt"])));

    let (code, text) = shown(refused);
    assert_eq!(
        (code, text.as_str()),
        (IpcErrorCode::Unsupported, "This archive can't be changed")
    );
    assert_eq!(received(&events).len(), 1, "no job was added");
}
