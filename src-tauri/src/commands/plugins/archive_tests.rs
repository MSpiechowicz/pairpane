//! The choice of an archive plugin and the reader that the archive code is handed: what is chosen for which name, that
//! nothing is made until a plugin is turned on, what each failure is told as, and that one session runs at a time. The
//! plugins are real components (`pairpane_plugins::testing`); the one that reads is chosen by the first byte of the archive
//! (see `tests/fixtures/archive.wat` there).

use std::cell::Cell;
use std::io::{self, ErrorKind, Read};
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::mpsc;
use std::thread;

use pairpane_core::archive::{
    ArchivePlugin, Flow, IndexEntry, Input, PluginEntry, PluginSession, build_index, open_source,
};
use pairpane_core::model::ArchiveFormat;
use pairpane_core::view::ViewFile;
use pairpane_core::view::{is_refusal, is_transient};
use pairpane_plugins::testing::{ARCHIVE, ArchiveDesc, archive_bytes};

use super::archive::ArchiveReader;
use super::tests::{Rig, echo, shown};
use super::viewer_tests::viewer;
use super::*;
use crate::commands::archives::Archives;

/// The bytes of a test archive plugin `id` that reads the files that end in one of `extensions`.
pub(in crate::commands) fn reader(id: &str, extensions: &[&str]) -> Vec<u8> {
    archive_bytes(
        &ArchiveDesc {
            id: id.to_owned(),
            extensions: extensions.iter().map(|extension| (*extension).to_owned()).collect(),
            ..ArchiveDesc::default()
        },
        ARCHIVE,
    )
}

/// A rig with the archive plugin `arc` of the files that end in `.ark` turned on, and the archives that look for it.
pub(in crate::commands) fn rig_with_reader() -> (Rig, PluginRef, Archives) {
    let rig = Rig::new();
    rig.put("arc.wasm", &reader("arc", &["ark"]));
    let plugin = rig.turn_on("arc");
    let archives = Archives::with_plugins(rig.plugins.clone());

    (rig, plugin, archives)
}

/// Puts another file under the id `arc` of [`rig_with_reader`] (a new version) and turns it on instead.
fn replace_arc(rig: &Rig) -> PluginRef {
    rig.put(
        "arc.wasm",
        &archive_bytes(
            &ArchiveDesc {
                id: "arc".into(),
                version: "2.0".into(),
                extensions: vec!["ark".into()],
                ..ArchiveDesc::default()
            },
            ARCHIVE,
        ),
    );

    rig.turn_on("arc")
}

/// Turns on the plugins `ids` (all listed whole) together.
fn turn_on_all(rig: &Rig, ids: &[&str]) {
    let listed = rig.list();
    let wanted: Vec<PluginRef> = ids
        .iter()
        .map(|id| {
            let found = listed.plugins.iter().find(|plugin| plugin.id == *id).expect("listed");

            PluginRef {
                id: (*id).to_owned(),
                hash: found.hash.clone(),
            }
        })
        .collect();

    assert_eq!(rig.enable(wanted.clone()), wanted);
}

/// The id of the plugin chosen for the archive `name`.
fn chosen(rig: &Rig, name: &str) -> Option<String> {
    rig.plugins.archive_for(name).map(|found| found.plugin().id.clone())
}

/// Starts a session on `archive` with the flag of an operation that is not cancelled.
fn open(found: &ArchiveReader, archive: &[u8]) -> io::Result<(Box<dyn PluginSession>, Vec<PluginEntry>)> {
    found.open("pack.ark", &mut || Ok(archive.to_vec()), &Arc::default())
}

/// The error of starting a session on `archive` that is refused, and that the file was not read for: `data` is the
/// reading of the file, and it is counted.
fn refused_unread(found: &ArchiveReader, archive: &[u8]) -> io::Error {
    let reads = Cell::new(0);
    let error = found
        .open(
            "pack.ark",
            &mut || {
                reads.set(reads.get() + 1);

                Ok(archive.to_vec())
            },
            &Arc::default(),
        )
        .err()
        .expect("refused");

    assert_eq!(reads.get(), 0, "a refused session reads no byte of the file");

    error
}

/// The kind and the text of an error that is one of our own refusals.
fn refused<T>(result: io::Result<T>) -> (ErrorKind, String) {
    let error = result.err().expect("a refusal");
    assert!(is_refusal(&error), "{error}");

    (error.kind(), error.to_string())
}

#[test]
fn with_nothing_turned_on_no_plugin_is_chosen_and_no_engine_is_made() {
    let rig = Rig::new();
    rig.put("arc.wasm", &reader("arc", &["ark"]));

    assert!(rig.plugins.archive_for("a.ark").is_none());

    assert!(rig.enable(Vec::new()).is_empty());
    assert!(rig.plugins.archive_for("a.ark").is_none());
    assert!(!rig.plugins.host_built());
    assert!(Plugins::new(None).archive_for("a.ark").is_none());
}

#[test]
fn a_plugin_is_chosen_for_the_names_that_end_in_one_of_its_extensions() {
    let (rig, plugin, _archives) = rig_with_reader();

    assert_eq!(chosen(&rig, "a.ark").as_deref(), Some("arc"));
    assert_eq!(chosen(&rig, "A.ARK").as_deref(), Some("arc"));
    assert_eq!(chosen(&rig, "x.y.Ark").as_deref(), Some("arc"));
    assert_eq!(rig.plugins.archive_for("a.ark").expect("chosen").plugin(), &plugin);

    for name in ["a.txt", "a.ark.txt", "ark", ".ark", ""] {
        assert!(rig.plugins.archive_for(name).is_none(), "{name:?}");
    }
}

#[test]
fn a_built_in_extension_is_never_given_to_a_plugin() {
    let rig = Rig::new();
    rig.put("arc.wasm", &reader("arc", &["ark", "zip", "tar.gz", "7z"]));
    rig.turn_on("arc");

    assert_eq!(chosen(&rig, "a.ark").as_deref(), Some("arc"));
    for name in ["a.zip", "a.ZIP", "a.tar.gz", "a.7z"] {
        assert!(rig.plugins.archive_for(name).is_none(), "{name}");
    }
}

#[test]
fn of_several_plugins_the_longest_extension_wins_and_then_the_lowest_id() {
    let rig = Rig::new();
    rig.put("b.wasm", &reader("b", &["ark"]));
    rig.put("a.wasm", &reader("a", &["ark"]));
    rig.put("c.wasm", &reader("c", &["x.ark"]));
    rig.put("off.wasm", &reader("off", &["ark", "y.ark"]));
    turn_on_all(&rig, &["b", "a", "c"]);

    assert_eq!(chosen(&rig, "q.ark").as_deref(), Some("a"));
    assert_eq!(chosen(&rig, "q.x.ark").as_deref(), Some("c"));
    // A plugin that is listed but not turned on is not a candidate, whatever it declares.
    assert_eq!(chosen(&rig, "q.y.ark").as_deref(), Some("a"));
}

#[test]
fn a_column_or_a_viewer_is_never_chosen_for_an_archive() {
    let rig = Rig::new();
    rig.put("view.wasm", &viewer("view", &["ark"]));
    rig.put("echo.wasm", &echo("echo", 0));
    turn_on_all(&rig, &["view", "echo"]);

    assert!(rig.plugins.archive_for("a.ark").is_none());
}

#[test]
fn a_plugin_that_was_turned_off_is_not_chosen_any_more() {
    let (rig, _plugin, _archives) = rig_with_reader();
    assert!(rig.plugins.archive_for("a.ark").is_some());

    assert!(rig.enable(Vec::new()).is_empty());

    assert!(rig.plugins.archive_for("a.ark").is_none());
}

#[test]
fn a_session_lists_the_archive_and_reads_its_entries() {
    let (rig, _plugin, _archives) = rig_with_reader();
    let found = rig.plugins.archive_for("pack.ark").expect("chosen");

    let (mut session, entries) = open(&found, b"a123").expect("opened");

    assert_eq!(
        entries,
        vec![
            PluginEntry {
                path: "a.txt".into(),
                dir: false,
                size: 5,
                modified: Some(1_700_000_000_000),
            },
            PluginEntry {
                path: "d/".into(),
                dir: true,
                size: 0,
                modified: None,
            },
            PluginEntry {
                path: "d/b.txt".into(),
                dir: false,
                size: 3,
                modified: Some(-1000),
            },
        ]
    );
    assert_eq!(session.read(0).expect("read"), b"hello");
    assert_eq!(session.read(2).expect("read"), b"123");
}

#[test]
fn what_the_plugin_cannot_do_is_told_as_a_fixed_text() {
    let (rig, _plugin, _archives) = rig_with_reader();
    let found = rig.plugins.archive_for("pack.ark").expect("chosen");

    for (archive, text) in [
        (b"n".as_slice(), "the plugin cannot read this archive"),
        (b"m", "the archive has too many entries for the plugin"),
        (b"b", "the plugin's list of entries is not usable"),
    ] {
        let (kind, shown) = refused(open(&found, archive));

        assert_eq!(kind, ErrorKind::InvalidData, "{text}");
        assert_eq!(shown, text);
    }
}

#[test]
fn an_entry_that_cannot_be_read_fails_alone_and_a_trap_ends_the_session() {
    let (rig, _plugin, _archives) = rig_with_reader();
    let found = rig.plugins.archive_for("pack.ark").expect("chosen");

    // `z` has nothing for the second entry; the first still reads.
    let (mut session, _) = open(&found, b"z").expect("opened");
    assert_eq!(
        refused(session.read(1)),
        (ErrorKind::InvalidData, "the plugin cannot read this entry".to_owned())
    );
    assert_eq!(session.read(0).expect("the session goes on"), b"hello");
    drop(session);

    // `x` traps in the first read: that read fails, and so does every later one.
    let (mut session, _) = open(&found, b"x").expect("opened");
    assert_eq!(
        refused(session.read(0)),
        (ErrorKind::InvalidData, "the plugin cannot read this entry".to_owned())
    );
    assert_eq!(
        refused(session.read(2)),
        (ErrorKind::InvalidData, "the plugin cannot read this entry".to_owned())
    );
}

#[test]
fn a_cancel_is_interrupted_whether_it_is_the_operation_s_or_the_app_s() {
    let (rig, _plugin, _archives) = rig_with_reader();
    let found = rig.plugins.archive_for("pack.ark").expect("chosen");

    // `l` never ends in `entries`: only the flag ends it.
    let raised: Arc<AtomicBool> = Arc::new(AtomicBool::new(true));
    let error = found
        .open("pack.ark", &mut || Ok(b"l".to_vec()), &raised)
        .err()
        .expect("stopped");
    assert_eq!(error.kind(), ErrorKind::Interrupted);

    let (mut session, _) = open(&found, b"a").expect("opened");
    rig.plugins.shut_down();
    assert_eq!(session.read(0).expect_err("stopped").kind(), ErrorKind::Interrupted);
    drop(session);
    assert_eq!(
        open(&found, b"a").err().expect("stopped").kind(),
        ErrorKind::Interrupted
    );
}

#[test]
fn the_app_exiting_stops_a_listing_that_runs() {
    let (rig, _plugin, _archives) = rig_with_reader();
    let found = rig.plugins.archive_for("pack.ark").expect("chosen");

    thread::scope(|scope| {
        let found = &found;
        // `l` never ends in `entries`, and the flag of the operation is never raised: only the exit ends it.
        let runs = scope.spawn(move || {
            found
                .open("pack.ark", &mut || Ok(b"l".to_vec()), &Arc::default())
                .err()
                .map(|error| error.kind())
        });

        while !rig.plugins.archive_running() {
            thread::yield_now();
        }
        rig.plugins.shut_down();

        assert_eq!(runs.join().expect("joined"), Some(ErrorKind::Interrupted));
    });

    assert!(!rig.plugins.archive_running(), "the place is given back");
}

#[test]
fn a_session_while_another_one_runs_is_refused_as_busy_until_it_ends() {
    let (rig, _plugin, _archives) = rig_with_reader();
    let found = rig.plugins.archive_for("pack.ark").expect("chosen");
    let cancel: Arc<AtomicBool> = Arc::default();
    let (opened, ready) = mpsc::channel();

    thread::scope(|scope| {
        let (found, cancel) = (&found, &cancel);
        let runs = scope.spawn(move || {
            // `r` never ends in the second read: the session is held until the flag is raised.
            let (mut session, _) = found
                .open("pack.ark", &mut || Ok(b"r".to_vec()), cancel)
                .expect("opened");
            opened.send(()).expect("told");

            session.read(1).expect_err("stopped").kind()
        });
        ready.recv().expect("the session is open");

        let busy = refused_unread(found, b"a");
        assert!(is_refusal(&busy) && is_transient(&busy), "{busy}");
        assert_eq!(busy.to_string(), "a plugin is reading another archive; try again");
        assert!(rig.plugins.archive_running());

        cancel.store(true, Ordering::Relaxed);
        assert_eq!(runs.join().expect("joined"), ErrorKind::Interrupted);
    });

    assert!(!rig.plugins.archive_running(), "the place is given back");
    assert!(open(&found, b"a").is_ok());
}

#[test]
fn a_plugin_that_was_turned_off_or_replaced_since_is_refused_with_a_fixed_text() {
    let (rig, plugin, _archives) = rig_with_reader();
    let found = rig.plugins.archive_for("pack.ark").expect("chosen");

    // Another file under the same id is turned on now: the one this reader means has changed.
    let replaced = replace_arc(&rig);
    assert_ne!(replaced, plugin);
    assert_eq!(
        refused(Err::<(), _>(refused_unread(&found, b"a"))),
        (
            ErrorKind::InvalidInput,
            "the plugin has changed; enable it again".to_owned()
        )
    );

    assert!(rig.enable(Vec::new()).is_empty());
    assert_eq!(
        refused(Err::<(), _>(refused_unread(&found, b"a"))),
        (ErrorKind::InvalidInput, "the plugin is not enabled".to_owned())
    );
    assert!(!rig.plugins.archive_running(), "a refused session holds no place");
}

#[test]
fn a_plugin_of_another_kind_is_refused_as_an_archive_reader_and_an_archive_plugin_as_the_others() {
    let rig = Rig::new();
    rig.put("view.wasm", &viewer("view", &["dat"]));
    rig.put("arc.wasm", &reader("arc", &["ark"]));
    rig.put("echo.wasm", &echo("echo", 0));
    turn_on_all(&rig, &["view", "arc", "echo"]);
    let listed = rig.list();
    let with = |id: &str| {
        let found = listed.plugins.iter().find(|plugin| plugin.id == id).expect("listed");

        PluginRef {
            id: id.to_owned(),
            hash: found.hash.clone(),
        }
    };
    let refuse = |id: &str, kind: PluginKind| shown(rig.plugins.shared.running(&with(id), kind));

    assert_eq!(
        refuse("view", PluginKind::Archive),
        (
            IpcErrorCode::InvalidInput,
            "the plugin does not read archives".to_owned()
        )
    );
    assert_eq!(
        refuse("echo", PluginKind::Archive),
        (
            IpcErrorCode::InvalidInput,
            "the plugin does not read archives".to_owned()
        )
    );
    assert_eq!(
        refuse("arc", PluginKind::Viewer),
        (IpcErrorCode::InvalidInput, "the plugin does not show files".to_owned())
    );
    assert_eq!(
        refuse("arc", PluginKind::Column),
        (
            IpcErrorCode::InvalidInput,
            "the plugin does not add a column".to_owned()
        )
    );
    assert!(rig.plugins.shared.running(&with("arc"), PluginKind::Archive).is_ok());
}

#[test]
fn a_plugin_turned_off_or_replaced_during_a_session_ends_it_with_a_fixed_text() {
    let (rig, _plugin, _archives) = rig_with_reader();
    let found = rig.plugins.archive_for("pack.ark").expect("chosen");
    let denied = |session: &mut Box<dyn PluginSession>, ordinal: u32| refused(session.read(ordinal));

    // `k` answers with how many reads the instance has done: the second read would be 2.
    let (mut session, _) = open(&found, b"k").expect("opened");
    assert_eq!(session.read(0).expect("read"), [1]);

    assert!(rig.enable(Vec::new()).is_empty());
    assert_eq!(
        denied(&mut session, 1),
        (ErrorKind::PermissionDenied, "the plugin is not enabled".to_owned())
    );

    // Turning it on again does not bring the session back: it ended, and the plugin was not entered again.
    rig.turn_on("arc");
    assert_eq!(
        denied(&mut session, 1),
        (ErrorKind::PermissionDenied, "the plugin is not enabled".to_owned())
    );
    drop(session);
    assert!(!rig.plugins.archive_running(), "the place is given back");

    // Another file under the same id is turned on now.
    let (mut session, _) = open(&found, b"k").expect("opened");
    assert_eq!(session.read(0).expect("read"), [1]);
    replace_arc(&rig);
    assert_eq!(
        denied(&mut session, 2),
        (
            ErrorKind::PermissionDenied,
            "the plugin has changed; enable it again".to_owned()
        )
    );
}

#[test]
fn an_extraction_stops_at_the_entry_after_the_one_where_the_plugin_was_turned_off() {
    let (rig, _plugin, _archives) = rig_with_reader();
    let found = rig.plugins.archive_for("pack.ark").expect("chosen");
    let archive = ViewFile::from_bytes(b"a".to_vec());
    let input = Input {
        file: &archive,
        path: Some(Path::new("pack.ark")),
        plugin: Some(found.as_ref()),
    };
    let cancel = AtomicBool::new(false);
    let index = build_index(ArchiveFormat::Plugin, &input, &cancel, None).expect("an index");
    let mut source = open_source(&index, &input, &cancel, None).expect("a source");
    let mut seen = Vec::new();

    // The two files of the archive; the plugin is turned off while the first is being written.
    let error = source
        .extract(&[0, 2], &mut |entry: &IndexEntry, data: &mut dyn Read| {
            let mut bytes = Vec::new();
            data.read_to_end(&mut bytes)?;
            seen.push((entry.path.clone(), bytes));
            assert!(rig.enable(Vec::new()).is_empty());

            Ok(Flow::Continue)
        })
        .expect_err("stopped");

    assert_eq!(error.kind(), ErrorKind::PermissionDenied);
    assert!(is_refusal(&error));
    assert_eq!(error.to_string(), "the plugin is not enabled");
    assert_eq!(seen, [("a.txt".to_owned(), b"hello".to_vec())]);
}
