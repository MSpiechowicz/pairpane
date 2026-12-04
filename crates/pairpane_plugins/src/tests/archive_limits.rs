//! What an archive reader may not do: the limits of a listing, of an entry, of the memory of a session and of the input.

use std::time::Duration;

use crate::{Limits, RunError};

use super::archive;
use super::archive::{listing, open, quick};

const MIB: usize = 1024 * 1024;

fn letters(count: u16) -> Vec<u8> {
    let mut data = vec![b'p'];
    data.extend(count.to_le_bytes());
    data
}

#[test]
fn more_entries_than_the_limit_are_refused() {
    let plugin = archive(&quick());

    assert_eq!(listing(&plugin, b"m").unwrap_err(), RunError::TooManyEntries);
    assert_eq!(
        RunError::TooManyEntries.to_string(),
        "the archive has too many entries for the plugin"
    );
}

#[test]
fn the_limit_of_entries_counts_exactly() {
    let at = |entries| {
        archive(&Limits {
            max_archive_entries: entries,
            ..quick()
        })
    };

    assert_eq!(listing(&at(3), b"a").unwrap().unwrap().len(), 3);
    assert_eq!(listing(&at(2), b"a").unwrap_err(), RunError::TooManyEntries);
    assert_eq!(listing(&at(0), b"e").unwrap(), Some(Vec::new()));
}

#[test]
fn twenty_thousand_entries_are_allowed() {
    let plugin = archive(&Limits {
        max_archive_entries: 20_001,
        ..quick()
    });

    assert_eq!(listing(&plugin, b"m").unwrap().unwrap().len(), 20_001);
}

#[test]
fn a_file_over_the_size_limit_makes_the_listing_unusable() {
    let plugin = archive(&quick());

    assert_eq!(listing(&plugin, b"b").unwrap_err(), RunError::BadListing);
    assert_eq!(
        RunError::BadListing.to_string(),
        "the plugin's list of entries is not usable"
    );
}

#[test]
fn the_size_limit_counts_exactly_and_spares_folders() {
    let at = |size| {
        archive(&Limits {
            max_archive_entry: size,
            ..quick()
        })
    };

    // The fixture declares files of 5 and 3 bytes, and a folder of 123.
    assert!(listing(&at(5), b"a").unwrap().is_some());
    assert_eq!(listing(&at(4), b"a").unwrap_err(), RunError::BadListing);
}

#[test]
fn a_path_must_be_one_to_4096_bytes() {
    let plugin = archive(&Limits {
        max_view_memory: 192 * MIB,
        ..quick()
    });

    assert_eq!(listing(&plugin, &letters(1)).unwrap().unwrap()[0].path, "a");
    assert_eq!(listing(&plugin, &letters(4096)).unwrap().unwrap()[0].path.len(), 4096);
    assert_eq!(listing(&plugin, &letters(4097)).unwrap_err(), RunError::BadListing);
    assert_eq!(listing(&plugin, &letters(0)).unwrap_err(), RunError::BadListing);
}

#[test]
fn an_entry_over_the_limit_fails_that_read_only() {
    let plugin = archive(&Limits {
        max_archive_entry: 5,
        ..quick()
    });
    let (mut session, _) = open(&plugin, b"a123456");

    assert_eq!(session.read(2).unwrap_err(), RunError::EntryTooBig);
    assert_eq!(RunError::EntryTooBig.to_string(), "an entry is too big for the plugin");
    assert_eq!(session.read(0).unwrap(), Some(b"hello".to_vec()));
    assert_eq!(open(&plugin, b"a12345").0.read(2).unwrap(), Some(b"12345".to_vec()));
}

#[test]
fn an_archive_over_the_limit_is_refused_without_running_the_plugin() {
    let plugin = archive(&Limits {
        max_archive_input: 8,
        ..quick()
    });
    // The plugin would never end on this archive, so a refusal shows it did not run (and costs no time to wait for).
    let mut over = vec![b'l'; 9];
    over[1] = b'x';

    assert_eq!(listing(&plugin, &over).unwrap_err(), RunError::InputTooBig);
    assert!(listing(&plugin, b"aaaaaaaa").unwrap().is_some());
}

#[test]
fn the_archive_counts_in_the_memory_of_the_session() {
    let limits = Limits {
        view_memory: MIB,
        max_view_memory: 8 * MIB,
        ..quick()
    };
    let mut data = vec![b'a'; 4 * MIB];
    data[1] = b'x';

    // The archive plus 1 MiB is under the maximum, so a 4 MiB archive fits.
    assert!(listing(&archive(&limits), &data).unwrap().is_some());
    // The same archive when the maximum is 2 MiB does not.
    let small = Limits {
        max_view_memory: 2 * MIB,
        ..limits
    };
    assert_eq!(listing(&archive(&small), &data).unwrap_err(), RunError::OutOfMemory);
}

#[test]
fn what_each_call_of_a_session_grows_adds_up() {
    // Every call grows the memory by 1 MiB: the listing and the first read fit in 2.5 MiB, with the start of the plugin,
    // but the second read does not, though no single call is over.
    let plugin = archive(&Limits {
        view_memory: 2 * MIB + MIB / 2,
        ..quick()
    });
    let (mut session, _) = open(&plugin, b"g");

    assert_eq!(session.read(0).unwrap(), Some(Vec::new()));
    assert_eq!(session.read(0).unwrap_err(), RunError::OutOfMemory);
    assert_eq!(session.read(0).unwrap_err(), RunError::Failed);

    // A new session has the whole budget again.
    assert_eq!(open(&plugin, b"g").0.read(0).unwrap(), Some(Vec::new()));
}

#[test]
fn a_plugin_that_grows_in_its_listing_beyond_the_budget_runs_out_of_memory() {
    let plugin = archive(&Limits {
        view_memory: MIB / 2,
        ..quick()
    });

    assert_eq!(listing(&plugin, b"g").unwrap_err(), RunError::OutOfMemory);
}

#[test]
fn a_read_may_hand_the_host_65_mib_in_each_call() {
    // Two reads that hand over more than 65 MiB between them: each has its own allowance.
    let plugin = archive(&Limits {
        archive_time: Duration::from_secs(120),
        ..Limits::default()
    });
    let mut data = vec![b'a'];
    data.resize(33 * MIB, 0);
    let (mut session, _) = open(&plugin, &data);

    assert_eq!(session.read(2).unwrap().unwrap().len(), 33 * MIB - 1);
    assert_eq!(session.read(2).unwrap().unwrap().len(), 33 * MIB - 1);
}

#[test]
fn a_read_over_65_mib_never_reaches_the_host() {
    // The limit of an entry is raised so that the fuel, not the check of the answer, is what stops this one.
    let plugin = archive(&Limits {
        archive_time: Duration::from_secs(120),
        max_archive_input: 70 * MIB,
        max_archive_entry: 70 * MIB as u64,
        ..Limits::default()
    });
    let mut data = vec![b'a'];
    data.resize(66 * MIB, 0);
    let (mut session, _) = open(&plugin, &data);

    assert_eq!(session.read(2).unwrap_err(), RunError::Failed);
    assert_eq!(session.read(0).unwrap_err(), RunError::Failed);
}
