//! What `columns_plugin` checks before a thread is taken, the answers in the order of the names, how a plugin that fails is
//! told, the budget of a call and the stop at exit. The plugins are real components (`pairpane_plugins::testing`).

use std::time::{Duration, Instant};

use pairpane_core::model::{PluginCell, PluginOutcome, PluginSortKey};
use pairpane_core::plugins::hash_of;
use pairpane_plugins::testing::{Desc, LONG, LOOP, TRAP, plugin_bytes};
use tauri::async_runtime::block_on;

use super::column::{BUDGET, Budget, RUN_THREADS, run};
use super::tests::{Rig, echo, fill, shown};
use super::*;

type Answer = CommandResult<Vec<Option<PluginOutcome>>>;

fn ask(rig: &Rig, names: &[&str], plugin: &PluginRef) -> Answer {
    let path = rig.dir.path().to_string_lossy().into_owned();

    block_on(rig.plugins.value(
        path,
        names.iter().map(|name| (*name).to_owned()).collect(),
        plugin.clone(),
    ))
}

fn shows(text: &str, size: f64) -> Option<PluginOutcome> {
    Some(PluginOutcome::Value(PluginCell {
        text: text.to_owned(),
        sort: Some(PluginSortKey::Number(size)),
    }))
}

/// A value with no sort key.
fn plain(text: &str) -> Option<PluginOutcome> {
    Some(PluginOutcome::Value(PluginCell {
        text: text.to_owned(),
        sort: None,
    }))
}

fn problem(text: &str) -> Option<PluginOutcome> {
    Some(PluginOutcome::Problem {
        problem: text.to_owned(),
    })
}

/// A rig with the plugin `bytes` turned on as `id`, and the files `files` in the folder of the page (the config folder).
fn with_plugin(id: &str, bytes: &[u8], files: &[(&str, &[u8])]) -> (Rig, PluginRef) {
    let rig = Rig::new();
    rig.put(&format!("{id}.wasm"), bytes);
    for (name, content) in files {
        fs::write(rig.dir.path().join(name), content).expect("file");
    }
    let plugin = rig.turn_on(id);

    (rig, plugin)
}

#[test]
fn the_values_come_back_in_the_order_of_the_names_with_none_for_what_has_none() {
    let (rig, plugin) = with_plugin(
        "echo",
        &echo("echo", 4),
        &[("a.txt", b"abcdefgh"), ("b.txt", b"xy"), ("empty.txt", b"")],
    );
    fs::create_dir(rig.dir.path().join("dir")).expect("a folder");

    let answer = ask(
        &rig,
        &[
            "b.txt",
            "missing.txt",
            "a.txt",
            "dir",
            "empty.txt",
            "../a.txt",
            "",
            "a.txt",
        ],
        &plugin,
    )
    .expect("values");

    assert_eq!(
        answer,
        vec![
            shows("xy", 2.0),
            None,
            shows("abcd", 8.0),
            None,
            None,
            None,
            None,
            shows("abcd", 8.0)
        ]
    );
}

#[test]
fn a_plugin_that_reads_only_the_name_and_size_is_given_no_head() {
    let (rig, plugin) = with_plugin("echo", &echo("echo", 0), &[("a.txt", b"abcdefgh")]);

    assert_eq!(
        ask(&rig, &["a.txt"], &plugin).expect("values"),
        vec![shows("a.txt", 8.0)]
    );
}

#[cfg(unix)]
#[test]
fn a_link_is_no_file() {
    let (rig, plugin) = with_plugin("echo", &echo("echo", 0), &[("a.txt", b"abc")]);
    std::os::unix::fs::symlink(rig.dir.path().join("a.txt"), rig.dir.path().join("link.txt")).expect("link");

    assert_eq!(ask(&rig, &["link.txt"], &plugin).expect("values"), vec![None]);
}

#[test]
fn more_names_than_the_cap_are_refused() {
    let (rig, plugin) = with_plugin("echo", &echo("echo", 0), &[]);
    let names = vec!["a.txt"; 65];

    let (code, _) = shown(ask(&rig, &names, &plugin));

    assert_eq!(code, IpcErrorCode::InvalidInput);
    assert!(ask(&rig, &names[..64], &plugin).is_ok());
}

#[test]
fn a_plugin_that_is_not_turned_on_is_refused() {
    let rig = Rig::new();
    rig.put("echo.wasm", &echo("echo", 0));
    let listed = rig.list();
    let plugin = PluginRef {
        id: "echo".into(),
        hash: listed.plugins[0].hash.clone(),
    };

    let (code, text) = shown(ask(&rig, &["a.txt"], &plugin));

    assert_eq!(
        (code, text.as_str()),
        (IpcErrorCode::InvalidInput, "the plugin is not enabled")
    );
}

#[test]
fn a_plugin_with_another_hash_than_the_one_turned_on_is_refused_as_changed() {
    let (rig, plugin) = with_plugin("echo", &echo("echo", 0), &[("a.txt", b"abc")]);
    let changed = PluginRef {
        hash: hash_of(b"another file"),
        ..plugin
    };

    let (code, text) = shown(ask(&rig, &["a.txt"], &changed));

    assert_eq!(
        (code, text.as_str()),
        (IpcErrorCode::InvalidInput, "the plugin has changed; enable it again")
    );
}

#[test]
fn a_file_that_changed_never_runs_until_it_is_turned_on_again() {
    let (rig, plugin) = with_plugin("echo", &echo("echo", 0), &[("a.txt", b"abc")]);
    rig.put("echo.wasm", &echo("echo", 8));

    // The page has not listed again yet: the plugin that was turned on is the one that runs.
    assert!(ask(&rig, &["a.txt"], &plugin).is_ok());

    rig.list();

    let (_, text) = shown(ask(&rig, &["a.txt"], &plugin));
    assert_eq!(text, "the plugin is not enabled");
    let again = rig.turn_on("echo");
    assert_eq!(ask(&rig, &["a.txt"], &again).expect("values"), vec![shows("abc", 3.0)]);
}

#[test]
fn a_plugin_that_fails_on_a_file_is_told_with_a_fixed_text_and_the_next_file_is_tried() {
    let trap = plugin_bytes(&Desc::default(), TRAP);
    let (rig, plugin) = with_plugin(
        "echo",
        &trap,
        &[("thirteen", &[b'a'; 13]), ("fourteen", &[b'a'; 14]), ("fine", b"abc")],
    );

    let answer = ask(&rig, &["thirteen", "fourteen", "fine"], &plugin).expect("values");

    assert_eq!(
        answer,
        vec![problem("the plugin failed"), problem("the plugin failed"), plain("ok")]
    );
}

#[test]
fn a_value_that_is_too_long_is_told_and_not_cut() {
    let long = plugin_bytes(&Desc::default(), LONG);
    let (rig, plugin) = with_plugin("echo", &long, &[("big", &[b'a'; 300]), ("small", &[b'a'; 10])]);

    let answer = ask(&rig, &["big", "small"], &plugin).expect("values");

    assert_eq!(answer[0], problem("the plugin's value is too long"));
    assert_eq!(answer[1], plain(&"a".repeat(10)));
}

#[test]
fn a_plugin_that_never_ends_is_stopped_and_told() {
    let endless = plugin_bytes(&Desc::default(), LOOP);
    let (rig, plugin) = with_plugin("echo", &endless, &[("a.txt", b"abc")]);

    let answer = ask(&rig, &["a.txt"], &plugin).expect("values");

    assert_eq!(answer, vec![problem("the plugin took too long")]);
}

#[test]
fn a_call_is_answered_as_far_as_its_budget_goes_and_always_gets_to_the_first_file() {
    let (rig, plugin) = with_plugin(
        "echo",
        &echo("echo", 16),
        &[("a", b"abcdef"), ("b", b"abcdef"), ("c", b"abcdef"), ("d", b"abcdef")],
    );
    let running = rig
        .plugins
        .shared
        .running(&plugin, PluginKind::Column)
        .expect("turned on");
    let folder = rig.dir.path();
    let names: Vec<Option<String>> = ["a", "b", "c", "d"].map(|name| Some(name.to_owned())).to_vec();
    let cancel = Arc::new(AtomicBool::new(false));
    let run_with = |budget| run(&running, folder, &names, &cancel, budget, || true).expect("values");

    // 6 bytes read after the first file, 12 after the second: the third is left for the next call.
    assert_eq!(run_with(Budget { bytes: 10, ..BUDGET }).len(), 2);
    assert_eq!(run_with(Budget { bytes: 0, ..BUDGET }).len(), 1);
    assert_eq!(
        run_with(Budget {
            time: Duration::ZERO,
            ..BUDGET
        })
        .len(),
        1
    );
    assert_eq!(run_with(BUDGET).len(), 4);
}

#[test]
fn a_call_stops_with_what_it_answered_when_the_plugin_is_turned_off_in_the_middle() {
    let (rig, plugin) = with_plugin(
        "echo",
        &echo("echo", 16),
        &[("a", b"abc"), ("b", b"abc"), ("c", b"abc")],
    );
    let running = rig
        .plugins
        .shared
        .running(&plugin, PluginKind::Column)
        .expect("turned on");
    let names: Vec<Option<String>> = ["a", "b", "c"].map(|name| Some(name.to_owned())).to_vec();
    let cancel = Arc::new(AtomicBool::new(false));
    let asked = std::cell::Cell::new(0);
    // Still on when the second file is about to be asked for, off before the third.
    let still_on = || {
        asked.set(asked.get() + 1);

        asked.get() < 2
    };

    let answer = run(&running, rig.dir.path(), &names, &cancel, BUDGET, still_on).expect("values");

    assert_eq!(answer, vec![shows("abc", 3.0), shows("abc", 3.0)]);
}

#[test]
fn a_plugin_turned_off_by_a_listing_is_no_longer_run() {
    let (rig, plugin) = with_plugin("echo", &echo("echo", 0), &[("a.txt", b"abc")]);
    assert!(rig.plugins.shared.is_on(&plugin));

    fs::remove_file(rig.folder().join("echo.wasm")).expect("removed");
    rig.list();

    assert!(!rig.plugins.shared.is_on(&plugin));
}

#[test]
fn a_call_is_refused_as_busy_when_both_places_are_taken() {
    let (rig, plugin) = with_plugin("echo", &echo("echo", 0), &[("a.txt", b"abc")]);
    let _taken = fill(&rig.plugins.shared.runs, RUN_THREADS);

    let (code, _) = shown(ask(&rig, &["a.txt"], &plugin));

    assert_eq!(code, IpcErrorCode::Busy);
}

#[test]
fn nothing_runs_after_the_app_is_exiting() {
    let (rig, plugin) = with_plugin("echo", &echo("echo", 0), &[("a.txt", b"abc")]);
    rig.plugins.shut_down();

    let (code, _) = shown(ask(&rig, &["a.txt"], &plugin));

    assert_eq!(code, IpcErrorCode::Io);
}

#[test]
fn a_plugin_that_runs_is_stopped_quickly_when_the_app_exits() {
    let endless = plugin_bytes(&Desc::default(), LOOP);
    let (rig, plugin) = with_plugin("echo", &endless, &[("a.txt", b"abc")]);
    let stopper = rig.plugins.clone();
    let started = Instant::now();

    let thread = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        stopper.shut_down();
    });
    let (code, _) = shown(ask(&rig, &["a.txt"], &plugin));
    thread.join().expect("thread");

    assert_eq!(code, IpcErrorCode::Io);
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[test]
fn no_refusal_holds_a_path() {
    let (rig, plugin) = with_plugin("echo", &echo("echo", 0), &[("a.txt", b"abc")]);
    let shown_path = rig.dir.path().to_string_lossy().into_owned();
    let changed = PluginRef {
        hash: hash_of(b"another file"),
        ..plugin.clone()
    };
    let unknown = PluginRef {
        id: "unknown".into(),
        ..plugin
    };

    for refusal in [
        shown(ask(&rig, &["a.txt"], &changed)),
        shown(ask(&rig, &["a.txt"], &unknown)),
        shown(ask(&rig, &vec!["a.txt"; 65], &unknown)),
    ] {
        assert!(!refusal.1.contains(&shown_path), "{}", refusal.1);
    }
}
