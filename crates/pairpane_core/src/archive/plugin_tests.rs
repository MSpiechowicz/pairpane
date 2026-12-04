//! Archives that a plugin reads, through a fake plugin: the index, what is refused, where an entry's data comes from, a
//! plugin that lists the archive differently the second time, and how a cancel reaches the plugin.

use std::io::{self, Read};
use std::panic::{self, AssertUnwindSafe};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use pretty_assertions::assert_eq;

use crate::model::{ArchiveFormat, PluginRef};

use super::plugin_fake::{ARCHIVE, Fake, entry, reference};
use super::testing::{Counting, idle};
use super::{
    ArchiveIndex, ArchivePlugin, Flow, IndexEntry, Input, MAX_PLUGIN_ARCHIVE, Place, PluginEntry, ReadAt, build_index,
    mirrored, open_source, records,
};

fn file() -> Vec<u8> {
    ARCHIVE.to_vec()
}

fn input<'a>(file: &'a dyn ReadAt, plugin: Option<&'a dyn ArchivePlugin>) -> Input<'a> {
    Input {
        file,
        path: Some(Path::new("/somewhere/x.fake")),
        plugin,
    }
}

fn index_of(fake: &Fake) -> ArchiveIndex {
    build_index(ArchiveFormat::Plugin, &input(&file(), Some(fake)), &idle(), None).expect("an index")
}

/// What extracting `wanted` gives: the entries seen with what their readers hold, or the error of the reader.
fn extracted(
    fake: &Fake,
    index: &ArchiveIndex,
    wanted: &[u32],
    cancel: &AtomicBool,
) -> io::Result<Vec<(String, io::Result<Vec<u8>>)>> {
    let bytes = file();
    let input = input(&bytes, Some(fake));
    let mut source = open_source(index, &input, cancel, None)?;
    let mut seen = Vec::new();

    source.extract(wanted, &mut |entry: &IndexEntry, reader: &mut dyn Read| {
        let mut data = Vec::new();
        let read = reader.read_to_end(&mut data).map(|_| data);
        seen.push((entry.path.clone(), read));

        Ok(Flow::Continue)
    })?;

    Ok(seen)
}

#[test]
fn the_listing_of_the_plugin_is_the_index_with_its_own_positions_and_the_plugin_it_came_from() {
    let fake = Fake::new();
    let index = index_of(&fake);

    assert_eq!(index.format(), ArchiveFormat::Plugin);
    assert_eq!(index.plugin(), Some(&reference()));
    assert!(!index.truncated());
    assert_eq!(index.entries().len(), 4);
    assert_eq!(index.entries()[2].path, "d/b.txt");
    assert_eq!(index.entries()[2].place, Place::Plugin(2));
    assert_eq!(index.entries()[2].size, 4);
    assert_eq!(index.entries()[0].modified, Some(1_000));
    assert_eq!(fake.named.lock().expect("lock").as_slice(), ["x.fake"]);

    let root: Vec<_> = index
        .list("")
        .expect("root")
        .iter()
        .map(|child| (child.name, child.dir))
        .collect();
    assert_eq!(root, [("a.txt", false), ("d", true)]);
}

#[test]
fn an_entry_with_an_unsafe_name_is_kept_but_never_listed_or_selected() {
    let index = index_of(&Fake::new());

    assert_eq!(index.refused(), 1);
    assert!(index.entries()[3].refused.is_some());
    assert!(index.find("", "evil").is_none());
    assert!(
        index
            .select("", &[])
            .expect("selection")
            .items
            .iter()
            .all(|item| item.entry.ordinal != 3)
    );
}

#[test]
fn without_a_plugin_the_archive_cannot_be_read_here() {
    let index = index_of(&Fake::new());
    let bytes = file();
    let bare = input(&bytes, None);

    let listing = records(ArchiveFormat::Plugin, &bare, &idle(), 0, None, &mut |_| Flow::Continue).unwrap_err();
    assert_eq!(listing.kind(), io::ErrorKind::Unsupported);
    assert_eq!(listing.to_string(), "this archive cannot be read here");

    let building = build_index(ArchiveFormat::Plugin, &bare, &idle(), None).unwrap_err();
    assert_eq!(building.to_string(), "this archive cannot be read here");

    let source = open_source(&index, &bare, &idle(), None).err().expect("refused");
    assert_eq!(source.kind(), io::ErrorKind::Unsupported);
    assert_eq!(source.to_string(), "this archive cannot be read here");
}

#[test]
fn a_file_over_the_limit_is_refused_without_reading_a_byte() {
    struct Huge(Counting);

    impl ReadAt for Huge {
        fn size(&self) -> io::Result<u64> {
            Ok(MAX_PLUGIN_ARCHIVE + 1)
        }

        fn read_at(&self, buffer: &mut [u8], offset: u64) -> io::Result<usize> {
            self.0.read_at(buffer, offset)
        }
    }

    let huge = Huge(Counting::new(vec![0; 16]));
    let fake = Fake::new();

    let error = build_index(ArchiveFormat::Plugin, &input(&huge, Some(&fake)), &idle(), None).unwrap_err();

    assert_eq!(error.to_string(), "the archive is too big for the plugin");
    assert_eq!(huge.0.read(), 0);
    assert_eq!(fake.opened.load(Ordering::Relaxed), 0);
}

#[test]
fn a_plugin_that_refuses_to_open_is_refused_without_reading_a_byte_of_the_file() {
    let mut fake = Fake::new();
    fake.refuses = true;
    let counting = Counting::new(file());

    let error = build_index(ArchiveFormat::Plugin, &input(&counting, Some(&fake)), &idle(), None).unwrap_err();

    assert_eq!(error.to_string(), "the fake is turned off");
    assert_eq!(counting.read(), 0);
}

#[test]
fn a_cancel_that_is_up_stops_() {
    let fake = Fake::new();
    let counting = Counting::new(file());
    let raised = AtomicBool::new(true);

    let error = build_index(ArchiveFormat::Plugin, &input(&counting, Some(&fake)), &raised, None).unwrap_err();

    assert_eq!(error.kind(), io::ErrorKind::Interrupted);
    assert_eq!(counting.read(), 0);
    assert_eq!(fake.opened.load(Ordering::Relaxed), 0);
}

#[test]
fn an_extraction_gets_the_data_of_each_wanted_entry_and_lists_the_archive_again() {
    let fake = Fake::new();
    let index = index_of(&fake);

    let seen = extracted(&fake, &index, &[0, 1, 2], &idle()).expect("extracted");
    let seen: Vec<_> = seen
        .into_iter()
        .map(|(path, data)| (path, data.expect("data")))
        .collect();

    assert_eq!(
        seen,
        [
            ("a.txt".to_owned(), b"alpha".to_vec()),
            ("d".to_owned(), Vec::new()),
            ("d/b.txt".to_owned(), b"beta".to_vec()),
        ]
    );
    assert_eq!(
        fake.opened.load(Ordering::Relaxed),
        2,
        "once for the index, once for the extraction"
    );
}

#[test]
fn an_extraction_without_wanted_entries_asks_the_plugin_for_nothing() {
    let fake = Fake::new();
    let index = index_of(&fake);

    assert!(extracted(&fake, &index, &[], &idle()).expect("nothing").is_empty());
    assert_eq!(fake.opened.load(Ordering::Relaxed), 1);
}

#[test]
fn a_plugin_that_lists_the_archive_differently_is_refused_before_any_entry_is_handed_over() {
    let text = "the plugin listed the archive differently; open it again";

    let cases: [(&str, Vec<PluginEntry>); 4] = [
        ("one more", {
            let mut more = Fake::new().entries.into_inner().expect("entries");
            more.push(entry("x", false, 1));
            more
        }),
        (
            "one fewer",
            Fake::new().entries.into_inner().expect("entries")[..3].to_vec(),
        ),
        (
            "a size",
            vec![
                entry("a.txt", false, 6),
                entry("d/", true, 0),
                entry("d/b.txt", false, 4),
                entry("../evil", false, 3),
            ],
        ),
        (
            "a folder that became a file",
            vec![
                entry("a.txt", false, 5),
                entry("d/", false, 0),
                entry("d/b.txt", false, 4),
                entry("../evil", false, 3),
            ],
        ),
    ];

    for (what, listing) in cases {
        let fake = Fake::new();
        let index = index_of(&fake);
        fake.list(listing);

        let error = extracted(&fake, &index, &[0, 1, 2], &idle()).unwrap_err();

        assert_eq!(error.to_string(), text, "{what}");
    }
}

#[test]
fn a_difference_in_an_entry_that_is_not_wanted_is_let_through() {
    let fake = Fake::new();
    let index = index_of(&fake);
    fake.list(vec![
        entry("renamed", false, 99),
        entry("d/", true, 0),
        entry("d/b.txt", false, 4),
        entry("../evil", false, 3),
    ]);

    let seen = extracted(&fake, &index, &[2], &idle()).expect("extracted");

    assert_eq!(seen.len(), 1);
}

#[test]
fn an_index_of_another_plugin_is_refused() {
    let fake = Fake::new();
    let index = index_of(&fake);
    let other = Fake {
        plugin: PluginRef {
            id: "other".to_owned(),
            hash: "b".repeat(64),
        },
        ..Fake::new()
    };

    let error = extracted(&other, &index, &[0], &idle()).unwrap_err();

    assert_eq!(
        error.to_string(),
        "the plugin listed the archive differently; open it again"
    );
}

#[test]
fn data_that_is_not_the_declared_size_fails_that_entry_only() {
    let mut fake = Fake::new();
    fake.data[0] = b"alpha!".to_vec();
    fake.data[2] = b"be".to_vec();
    fake.data.push(Vec::new());
    let index = index_of(&fake);

    let seen = extracted(&fake, &index, &[0, 2], &idle()).expect("the extraction goes on");

    assert_eq!(
        seen[0].1.as_ref().unwrap_err().to_string(),
        "an entry holds more data than it declares"
    );
    assert!(seen[1].1.is_err(), "fewer bytes than declared");
}

#[test]
fn an_entry_the_plugin_cannot_read_fails_alone_and_a_cancel_or_a_plugin_that_may_not_run_ends_the_extraction() {
    let mut fake = Fake::new();
    fake.broken = Some((0, io::ErrorKind::InvalidData));
    let index = index_of(&fake);

    let seen = extracted(&fake, &index, &[0, 2], &idle()).expect("extracted");
    assert!(seen[0].1.is_err());
    assert_eq!(seen[1].1.as_ref().expect("the next one"), b"beta");

    fake.broken = Some((0, io::ErrorKind::Interrupted));
    let error = extracted(&fake, &index, &[0, 2], &idle()).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::Interrupted);

    // A plugin that was turned off ends it too, with its own error, and the entry after is not tried.
    fake.broken = Some((0, io::ErrorKind::PermissionDenied));
    let error = extracted(&fake, &index, &[0, 2], &idle()).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(error.to_string(), "the fake cannot read this");
}

#[test]
fn a_visitor_that_stops_ends_the_listing_and_the_extraction() {
    let fake = Fake::new();
    let bytes = file();
    let mut names = Vec::new();

    let cut = records(
        ArchiveFormat::Plugin,
        &input(&bytes, Some(&fake)),
        &idle(),
        0,
        None,
        &mut |record| {
            names.push(record.name);

            if names.len() == 2 { Flow::Stop } else { Flow::Continue }
        },
    )
    .expect("listed");

    assert!(!cut);
    assert_eq!(names, ["a.txt", "d/"]);

    let index = index_of(&fake);
    let input = input(&bytes, Some(&fake));
    let idle = idle();
    let mut source = open_source(&index, &input, &idle, None).expect("a source");
    let mut count = 0;
    source
        .extract(&[0, 1, 2], &mut |_, _| {
            count += 1;

            Ok(Flow::Stop)
        })
        .expect("extracted");

    assert_eq!(count, 1);
}

#[test]
fn the_mirror_follows_the_flag_and_gives_the_result_of_the_work() {
    let cancel = AtomicBool::new(false);

    let result = mirrored(&cancel, |mirror| {
        assert!(!mirror.load(Ordering::Relaxed));
        cancel.store(true, Ordering::Relaxed);

        // The watcher copies the flag by itself; wait for it as long as it takes.
        while !mirror.load(Ordering::Relaxed) {
            std::thread::yield_now();
        }

        7
    });

    assert_eq!(result, 7);
}

#[test]
fn a_mirror_starts_up_when_the_flag_already_is() {
    let cancel = AtomicBool::new(true);

    assert!(mirrored(&cancel, |mirror| mirror.load(Ordering::Relaxed)));
}

#[test]
fn work_that_panics_does_not_leave_the_mirror_waiting() {
    let cancel = AtomicBool::new(false);

    let outcome = panic::catch_unwind(AssertUnwindSafe(|| mirrored(&cancel, |_| panic!("the work fails"))));

    assert!(outcome.is_err());
}
