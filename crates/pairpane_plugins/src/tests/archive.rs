//! An archive reader: the world it is found by, what it lists and reads, and what a session keeps between calls.

use std::time::Duration;

use crate::{ArchiveEntry, ArchiveSession, Kind, Limits, LoadError, Plugin, RunError};

use super::{
    ARCHIVE, Desc, ECHO, VIEW, ViewerDesc, archive, archive_bytes, cancelled_soon, load_archive_with, not_cancelled,
    plugin_bytes, viewer_bytes, with,
};

/// Limits that keep the time tests short.
pub(super) fn quick() -> Limits {
    Limits {
        archive_time: Duration::from_millis(300),
        ..Limits::default()
    }
}

/// Opens `data`, which must have been listed.
pub(super) fn open(plugin: &Plugin, data: &[u8]) -> (ArchiveSession, Vec<ArchiveEntry>) {
    plugin
        .open_archive("x.ext", data, &not_cancelled())
        .expect("the archive opens")
        .expect("the plugin lists it")
}

pub(super) fn listing(plugin: &Plugin, data: &[u8]) -> Result<Option<Vec<ArchiveEntry>>, RunError> {
    plugin
        .open_archive("x.ext", data, &not_cancelled())
        .map(|opened| opened.map(|(_, entries)| entries))
}

fn file(path: &str, size: u64, modified: Option<i64>) -> ArchiveEntry {
    ArchiveEntry {
        path: path.into(),
        dir: false,
        size,
        modified,
    }
}

/// A column, a viewer and an archive reader, loaded by one host.
fn one_of_each() -> (Plugin, Plugin, Plugin) {
    let host = crate::Host::new().expect("the engine starts");
    let limits = Limits::default();

    (
        host.load(&plugin_bytes(&Desc::default(), ECHO), &limits).unwrap(),
        host.load(&viewer_bytes(&ViewerDesc::default(), VIEW), &limits).unwrap(),
        host.load(&archive_bytes(&ViewerDesc::default(), ARCHIVE), &limits)
            .unwrap(),
    )
}

#[test]
fn an_archive_reader_is_found_among_the_three_worlds_whichever_is_tried_first() {
    let (column, viewer, archive) = one_of_each();

    assert!(matches!(column.info().kind, Kind::Column { .. }));
    assert!(matches!(viewer.info().kind, Kind::Viewer { .. }));
    assert_eq!(
        archive.info().kind,
        Kind::Archive {
            extensions: vec!["dat".into()]
        }
    );
    assert_eq!(archive.info().id, "view");
}

#[test]
fn each_kind_refuses_what_another_kind_does() {
    let (column, viewer, reader) = one_of_each();

    assert_eq!(
        reader.value("n", 1, b"", &not_cancelled()).unwrap_err(),
        RunError::Failed
    );
    assert_eq!(reader.view("n", b"t", &not_cancelled()).unwrap_err(), RunError::Failed);
    for other in [&column, &viewer] {
        assert!(matches!(
            other.open_archive("x", b"a", &not_cancelled()),
            Err(RunError::Failed)
        ));
    }
}

fn refused(desc: &ViewerDesc) -> Option<LoadError> {
    load_archive_with(desc, ARCHIVE, &Limits::default()).err()
}

#[test]
fn the_description_of_a_reader_follows_the_rules_of_a_viewer() {
    let list = |names: &[&str]| with(|d: &mut ViewerDesc| d.extensions = names.iter().map(|&n| n.into()).collect());
    let seventeen: Vec<String> = (0..17).map(|index| format!("e{index}")).collect();

    assert_eq!(refused(&list(&["a", "tar.gz", "a-b_c"])), None);
    assert_eq!(refused(&list(&[])), Some(LoadError::BadDescription));
    assert_eq!(refused(&list(&["a", "a"])), Some(LoadError::BadDescription));
    assert_eq!(refused(&list(&["A"])), Some(LoadError::BadDescription));
    assert_eq!(refused(&list(&[".a"])), Some(LoadError::BadDescription));
    assert_eq!(
        refused(&with(|d: &mut ViewerDesc| d.extensions = seventeen.clone())),
        Some(LoadError::BadDescription)
    );
    assert_eq!(
        refused(&with(|d: &mut ViewerDesc| d.id = "Bad Id".into())),
        Some(LoadError::BadDescription)
    );
    assert_eq!(
        refused(&with(|d: &mut ViewerDesc| d.label = "l".repeat(25))),
        Some(LoadError::BadDescription)
    );
}

#[test]
fn the_texts_of_a_reader_are_cleaned() {
    let desc = with(|d: &mut ViewerDesc| {
        d.name = "a\u{202e}b".into();
        d.label = "x\ny".into();
    });
    let plugin = load_archive_with(&desc, ARCHIVE, &Limits::default()).unwrap();

    assert_eq!(plugin.info().name, "a\u{fffd}b");
    assert_eq!(plugin.info().label, "x\u{fffd}y");
}

#[test]
fn a_listing_and_the_reads_of_its_entries_round_trip() {
    let plugin = archive(&quick());
    let (mut session, entries) = open(&plugin, b"aXYZ");

    assert_eq!(
        entries,
        vec![
            file("a.txt", 5, Some(1_700_000_000_000)),
            ArchiveEntry {
                path: "d/".into(),
                dir: true,
                size: 0,
                modified: None
            },
            file("d/b.txt", 3, Some(-1000)),
        ]
    );
    assert_eq!(session.read(0).unwrap(), Some(b"hello".to_vec()));
    assert_eq!(session.read(1).unwrap(), Some(Vec::new()));
    assert_eq!(session.read(2).unwrap(), Some(b"XYZ".to_vec()));
    assert_eq!(session.read(3).unwrap(), None);
    assert_eq!(session.read(0).unwrap(), Some(b"hello".to_vec()));
}

#[test]
fn the_size_a_plugin_gives_a_folder_is_not_believed() {
    // The fixture declares 123 bytes for `d/`.
    let entries = listing(&archive(&quick()), b"a").unwrap().unwrap();

    assert!(entries[1].dir);
    assert_eq!(entries[1].size, 0);
}

#[test]
fn a_plugin_may_not_be_able_to_read_an_archive_or_find_it_empty() {
    let plugin = archive(&quick());

    assert!(matches!(listing(&plugin, b"n"), Ok(None)));
    assert!(matches!(listing(&plugin, b""), Ok(None)));
    assert!(matches!(listing(&plugin, b"?what"), Ok(None)));
    assert_eq!(listing(&plugin, b"e").unwrap(), Some(Vec::new()));
}

#[test]
fn names_are_passed_on_as_they_are_for_the_caller_to_judge() {
    let entries = listing(&archive(&quick()), b"u").unwrap().unwrap();
    let paths: Vec<&str> = entries.iter().map(|entry| entry.path.as_str()).collect();

    assert_eq!(paths, ["../escape.txt", "/etc/passwd", "a/../../b", "C:\\win.txt"]);
}

#[test]
fn a_read_may_return_more_than_the_listing_declared() {
    // Holding the plugin to its listing is for the caller, which reads the entry through a size guard.
    let plugin = archive(&quick());
    let (mut session, entries) = open(&plugin, b"s");

    assert_eq!(entries, vec![file("a.txt", 5, None)]);
    assert_eq!(session.read(0).unwrap(), Some(b"abcdef".to_vec()));
}

#[test]
fn the_plugin_gets_a_name_of_any_kind() {
    let plugin = archive(&quick());

    let opened = plugin.open_archive("日本語 🙂.ext", b"a", &not_cancelled());

    assert!(matches!(opened, Ok(Some(_))));
}

#[test]
fn a_session_keeps_its_instance_and_a_new_session_has_a_new_one() {
    let plugin = archive(&quick());
    let (mut first, _) = open(&plugin, b"k");

    assert_eq!(first.read(0).unwrap(), Some(vec![1]));
    assert_eq!(first.read(1).unwrap(), Some(vec![2]));
    assert_eq!(first.read(0).unwrap(), Some(vec![3]));

    let (mut second, _) = open(&plugin, b"k");

    assert_eq!(second.read(0).unwrap(), Some(vec![1]));
    assert_eq!(first.read(2).unwrap(), Some(vec![4]));
    assert_eq!(second.read(0).unwrap(), Some(vec![2]));
}

#[test]
fn sessions_of_one_plugin_run_at_the_same_time_from_several_threads() {
    let plugin = archive(&quick());

    std::thread::scope(|scope| {
        for index in 0..4_u8 {
            let plugin = &plugin;
            scope.spawn(move || {
                let mut data = vec![b'a'];
                data.extend([index; 8]);
                let (mut session, _) = open(plugin, &data);

                for _ in 0..5 {
                    assert_eq!(session.read(2).unwrap(), Some(vec![index; 8]));
                }
            });
        }
    });
}

#[test]
fn a_trap_ends_the_session_and_later_reads_fail() {
    let plugin = archive(&quick());
    let (mut session, _) = open(&plugin, b"xTAIL");

    let failure = session.read(0).unwrap_err();

    assert_eq!(failure, RunError::Failed);
    assert_eq!(failure.to_string(), "the plugin failed");
    // The entry the plugin would have read without any trouble.
    assert_eq!(session.read(2).unwrap_err(), RunError::Failed);
    assert_eq!(session.read(2).unwrap_err(), RunError::Failed);
    // Another session of the plugin is not touched.
    assert_eq!(open(&plugin, b"aTAIL").0.read(2).unwrap(), Some(b"TAIL".to_vec()));
}

#[test]
fn a_trap_after_a_refusal_of_memory_that_the_plugin_coped_with_is_a_trap_and_not_a_lack_of_memory() {
    let plugin = archive(&quick());
    let (mut session, _) = open(&plugin, b"o");

    // The first read is refused the memory it asked for, and goes on without it.
    assert_eq!(session.read(0).unwrap(), Some(b"hello".to_vec()));

    assert_eq!(session.read(1).unwrap_err(), RunError::Failed);
}

#[test]
fn a_read_that_never_ends_times_out_and_ends_the_session() {
    let plugin = archive(&Limits {
        archive_time: Duration::from_millis(100),
        ..Limits::default()
    });
    let (mut session, _) = open(&plugin, b"r");

    assert_eq!(session.read(0).unwrap(), Some(b"hello".to_vec()));
    assert_eq!(session.read(1).unwrap_err(), RunError::TimedOut);
    assert_eq!(session.read(0).unwrap_err(), RunError::Failed);
}

#[test]
fn a_listing_that_never_ends_times_out() {
    let plugin = archive(&Limits {
        archive_time: Duration::from_millis(100),
        ..Limits::default()
    });

    assert_eq!(listing(&plugin, b"l").unwrap_err(), RunError::TimedOut);
}

#[test]
fn a_cancel_stops_a_read_and_ends_the_session() {
    let plugin = archive(&Limits {
        archive_time: Duration::from_secs(60),
        ..Limits::default()
    });

    let (outcome, later) = cancelled_soon(|cancel| {
        let (mut session, _) = plugin.open_archive("x", b"r", cancel).unwrap().unwrap();

        (session.read(1), session.read(0))
    });

    assert_eq!(outcome.unwrap_err(), RunError::Cancelled);
    assert_eq!(later.unwrap_err(), RunError::Failed);
}

#[test]
fn a_cancel_stops_a_listing() {
    let plugin = archive(&Limits {
        archive_time: Duration::from_secs(60),
        ..Limits::default()
    });

    let outcome = cancelled_soon(|cancel| plugin.open_archive("x", b"l", cancel));

    assert_eq!(outcome.err(), Some(RunError::Cancelled));
}
