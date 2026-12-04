//! An archive that a plugin reads as one side of a comparison: it is read into its index through the plugin, and what the
//! plugin cannot read is the scan's error with a fixed text. The plugin is a real component (`plugins/archive_tests.rs`):
//! `a123` lists `a.txt` (5 bytes), a folder `d` and `d/b.txt` (3 bytes).

use std::fs;

use pairpane_core::model::CompareStatus;

use super::tests::{archive, folder, plain, scanned_with, statuses};
use super::*;
use crate::commands::plugins::archive_tests::rig_with_reader;
use crate::commands::testing::folder_with;

#[test]
fn a_plugin_archive_is_one_side_of_a_scan_by_its_index() {
    let (_rig, _plugin, archives) = rig_with_reader();
    let (side, _) = folder_with(&[("pack.ark", b"a123")]);
    let (_other, right) = folder_with(&[("a.txt", b"hello"), ("only-here.txt", b"x")]);

    let (_, events) = scanned_with(
        &archives,
        &Comparer::default(),
        (archive(&side.path().join("pack.ark"), ""), folder(&right)),
        plain(),
    );

    assert_eq!(
        statuses(&events),
        [
            // The plugin gives the entry a time in 2023, the file on the disk was written now.
            ("a.txt".to_owned(), CompareStatus::RightNewer),
            ("d".to_owned(), CompareStatus::LeftOnly),
            ("only-here.txt".to_owned(), CompareStatus::RightOnly),
        ]
    );
}

#[test]
fn a_plugin_archive_that_is_not_readable_now_is_the_scan_s_error_with_a_fixed_text() {
    let (rig, _plugin, archives) = rig_with_reader();
    let (side, _) = folder_with(&[("pack.ark", b"n")]);
    let (_other, right) = folder_with(&[("a.txt", b"alpha")]);
    let sides = || (archive(&side.path().join("pack.ark"), ""), folder(&right));
    let comparer = Comparer::default();

    let (_, events) = scanned_with(&archives, &comparer, sides(), plain());
    let [CompareEvent::Error { error }] = events.as_slice() else {
        panic!("one error and nothing else: {events:?}");
    };
    assert_eq!(error.message, "the plugin cannot read this archive");

    fs::write(side.path().join("pack.ark"), b"a123").expect("archive");
    assert!(rig.enable(Vec::new()).is_empty());
    let (_, events) = scanned_with(&archives, &comparer, sides(), plain());
    let [CompareEvent::Error { error }] = events.as_slice() else {
        panic!("one error and nothing else: {events:?}");
    };
    assert_eq!(error.message, "this is not an archive that can be opened");
}
