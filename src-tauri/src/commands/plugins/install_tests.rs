//! What `plugins_add` copies in and refuses, and what `plugins_open_folder` hands over. The picker is answered by the test, so
//! no screen is needed.

use std::path::Path;
use std::sync::Mutex;

use pairpane_core::plugins::{MAX_PLUGIN_BYTES, TOO_BIG, hash_of};
use pairpane_plugins::testing::{Desc, ECHO, plugin_bytes};
use tauri::async_runtime::block_on;
use tempfile::TempDir;

use super::install::{INSTALL_THREADS, Picker};
use super::tests::{Rig, echo, fill, shown};
use super::*;

/// A picker that picks `path` (nothing when `None`) and counts how often it was asked.
struct Picks {
    path: Option<PathBuf>,
    asked: Mutex<usize>,
}

impl Picker for Picks {
    fn pick_plugin(&self) -> Option<PathBuf> {
        *self.asked.lock().expect("not poisoned") += 1;

        self.path.clone()
    }
}

fn picks(path: Option<&Path>) -> Arc<Picks> {
    Arc::new(Picks {
        path: path.map(Path::to_owned),
        asked: Mutex::new(0),
    })
}

/// A folder (outside the plugins folder) that holds the file `name` with `bytes`, and the path of the file.
fn download(name: &str, bytes: &[u8]) -> (TempDir, PathBuf) {
    let folder = tempfile::tempdir().expect("folder");
    let file = folder.path().join(name);
    fs::write(&file, bytes).expect("file");

    (folder, file)
}

fn add(rig: &Rig, file: Option<&Path>) -> CommandResult<Option<PluginInfo>> {
    block_on(rig.plugins.add(picks(file)))
}

/// The names of what is in `folder`, in order.
fn names_in(folder: &Path) -> Vec<String> {
    let mut found = Vec::new();
    for entry in fs::read_dir(folder).expect("folder") {
        found.push(entry.expect("an entry").file_name().to_string_lossy().into_owned());
    }
    found.sort();

    found
}

#[test]
fn a_plugin_that_loads_is_copied_in_as_its_id_and_is_off() {
    let rig = Rig::new();
    let bytes = echo("my-plugin", 8);
    let (_downloads, picked) = download("whatever it was called.wasm", &bytes);

    let info = add(&rig, Some(&picked)).expect("added").expect("a plugin");

    assert_eq!((info.id.as_str(), info.file.as_str()), ("my-plugin", "my-plugin.wasm"));
    assert_eq!(
        (info.hash.as_str(), info.head_bytes, info.problem.as_deref()),
        (hash_of(&bytes).as_str(), 8, None)
    );
    assert_eq!(fs::read(rig.folder().join("my-plugin.wasm")).expect("copied"), bytes);
    assert_eq!(names_in(&rig.folder()), vec!["my-plugin.wasm"]);
    // It is on the list as it was answered, and off.
    assert_eq!(rig.list().plugins, vec![info.clone()]);
    let plugin = PluginRef {
        id: info.id,
        hash: info.hash,
    };
    let (_, text) = shown(block_on(rig.plugins.value(
        rig.dir.path().to_string_lossy().into_owned(),
        vec!["a".to_owned()],
        plugin,
    )));
    assert_eq!(text, "the plugin is not enabled");
}

#[test]
fn a_cancelled_picker_adds_nothing_and_makes_no_folder() {
    let rig = Rig::new();

    assert_eq!(add(&rig, None).expect("not an error"), None);

    assert!(!rig.folder().exists());
}

#[test]
fn a_file_that_is_no_plugin_is_refused_with_a_fixed_text_and_nothing_is_written() {
    let rig = Rig::new();
    let (_downloads, garbage) = download("garbage.wasm", b"this is not WebAssembly");
    let (_more, huge) = download(
        "huge.wasm",
        &vec![0; usize::try_from(MAX_PLUGIN_BYTES).expect("fits") + 1],
    );
    let (_other, folder) = download("folder.wasm", b"");
    fs::remove_file(&folder).expect("removed");
    fs::create_dir(&folder).expect("a folder");
    let missing = folder.with_file_name("missing.wasm");

    let answers = [garbage, huge, folder, missing].map(|file| shown(add(&rig, Some(&file))));

    let texts: Vec<(IpcErrorCode, &str)> = answers.iter().map(|(code, text)| (*code, text.as_str())).collect();
    assert_eq!(
        texts,
        vec![
            (IpcErrorCode::InvalidInput, "this file is not a Pairpane plugin"),
            (IpcErrorCode::InvalidInput, TOO_BIG),
            (IpcErrorCode::InvalidInput, "a plugin is a regular file only"),
            (IpcErrorCode::Io, "the plugin file cannot be read"),
        ]
    );
    assert!(!rig.folder().exists());
}

#[test]
fn an_id_that_is_installed_with_another_file_is_refused_and_the_installed_file_is_kept() {
    let rig = Rig::new();
    let first = echo("echo", 0);
    let other = plugin_bytes(
        &Desc {
            version: "9.9".into(),
            ..Desc::default()
        },
        ECHO,
    );
    let (_one, picked_first) = download("one.wasm", &first);
    let (_two, picked_other) = download("two.wasm", &other);
    add(&rig, Some(&picked_first)).expect("added");

    let (code, text) = shown(add(&rig, Some(&picked_other)));

    assert_eq!(code, IpcErrorCode::InvalidInput);
    assert_eq!(
        text,
        "a plugin with this id is installed already; remove the installed one first"
    );
    assert_eq!(fs::read(rig.folder().join("echo.wasm")).expect("kept"), first);
    assert_eq!(names_in(&rig.folder()), vec!["echo.wasm"]);
}

#[test]
fn adding_the_installed_file_again_changes_nothing() {
    let rig = Rig::new();
    let bytes = echo("echo", 0);
    let (_downloads, picked) = download("echo.wasm", &bytes);
    let first = add(&rig, Some(&picked)).expect("added");

    let again = add(&rig, Some(&picked)).expect("added again");

    assert_eq!(again, first);
    assert_eq!(names_in(&rig.folder()), vec!["echo.wasm"]);
}

#[test]
fn a_plugin_is_not_added_while_another_is_being_added() {
    let rig = Rig::new();
    let _taken = fill(&rig.plugins.shared.installs, INSTALL_THREADS);
    let picker = picks(None);

    let (code, _) = shown(block_on(rig.plugins.add(Arc::clone(&picker) as Arc<dyn Picker>)));

    assert_eq!(code, IpcErrorCode::Busy);
    assert_eq!(*picker.asked.lock().expect("not poisoned"), 0, "no dialog was opened");
}

#[test]
fn without_a_config_folder_nothing_is_added_or_opened() {
    let plugins = Plugins::new(None);
    let (_downloads, picked) = download("echo.wasm", &echo("echo", 0));

    let adding = shown(block_on(plugins.add(picks(Some(&picked)))));
    let opening = shown(block_on(plugins.open_folder(|_| Ok(()))));

    assert_eq!(adding, (IpcErrorCode::Unsupported, NO_FOLDER.to_owned()));
    assert_eq!(opening, (IpcErrorCode::Unsupported, NO_FOLDER.to_owned()));
}

#[test]
fn the_folder_is_made_and_handed_to_the_opener() {
    let rig = Rig::new();
    let opened = Arc::new(Mutex::new(Vec::new()));
    let record = Arc::clone(&opened);

    block_on(rig.plugins.open_folder(move |folder| {
        record.lock().expect("not poisoned").push(folder);

        Ok(())
    }))
    .expect("opened");

    assert!(rig.folder().is_dir());
    let handed = opened.lock().expect("not poisoned").clone();
    assert_eq!(handed.len(), 1);
    assert_eq!(
        fs::canonicalize(&handed[0]).expect("a path"),
        fs::canonicalize(rig.folder()).expect("a path")
    );
}

#[test]
fn an_opener_that_fails_is_told_with_a_fixed_text_that_holds_no_path() {
    let rig = Rig::new();

    let (code, text) = shown(block_on(
        rig.plugins
            .open_folder(|folder| Err(format!("no program for {folder}"))),
    ));

    assert_eq!(code, IpcErrorCode::Process);
    assert_eq!(text, "the plugins folder could not be opened");
}

/// A named pipe at `path`, through the `mkfifo` tool: rustix has no `mknodat` on Apple systems.
#[cfg(unix)]
fn make_pipe(path: &Path) {
    let made = std::process::Command::new("mkfifo")
        .arg(path)
        .status()
        .expect("mkfifo runs");
    assert!(made.success(), "a pipe");
}

#[cfg(unix)]
#[test]
fn a_pipe_is_refused_by_what_the_open_file_says_and_is_never_waited_on() {
    use super::install::open_regular;

    let folder = tempfile::tempdir().expect("folder");
    let pipe = folder.path().join("swapped.wasm");
    make_pipe(&pipe);

    // Opening a pipe for reading with no writer would wait for one for ever: this answers at once.
    let error = open_regular(&pipe, true).expect_err("not a file");
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
    assert_eq!(
        shown(add(&Rig::new(), Some(&pipe))),
        (IpcErrorCode::InvalidInput, "a plugin is a regular file only".to_owned())
    );
}

#[cfg(unix)]
#[test]
fn a_link_that_is_installed_is_no_plugin_and_is_never_read_through() {
    let rig = Rig::new();
    let bytes = echo("echo", 0);
    let (_downloads, picked) = download("echo.wasm", &bytes);
    fs::create_dir_all(rig.folder()).expect("folder");
    std::os::unix::fs::symlink(&picked, rig.folder().join("echo.wasm")).expect("link");

    let (code, _) = shown(add(&rig, Some(&picked)));

    // Same bytes behind the link, and still it is not the installed plugin: a regular file is.
    assert_eq!(code, IpcErrorCode::InvalidInput);
}

#[cfg(unix)]
#[test]
fn a_leftover_temporary_file_that_is_a_link_is_removed_and_what_it_pointed_to_is_not_written() {
    let rig = Rig::new();
    let bytes = echo("echo", 0);
    let (_downloads, picked) = download("echo.wasm", &bytes);
    let (_victim_folder, victim) = download("victim.txt", b"precious");
    fs::create_dir_all(rig.folder()).expect("folder");
    std::os::unix::fs::symlink(&victim, rig.folder().join("echo.wasm.tmp")).expect("link");

    add(&rig, Some(&picked)).expect("added");

    assert_eq!(fs::read(&victim).expect("untouched"), b"precious");
    assert_eq!(fs::read(rig.folder().join("echo.wasm")).expect("installed"), bytes);
    assert!(
        fs::symlink_metadata(rig.folder().join("echo.wasm"))
            .expect("there")
            .is_file()
    );
    assert_eq!(names_in(&rig.folder()), vec!["echo.wasm"]);
}

#[test]
fn a_leftover_temporary_file_of_an_earlier_try_is_replaced() {
    let rig = Rig::new();
    let bytes = echo("echo", 0);
    let (_downloads, picked) = download("echo.wasm", &bytes);
    rig.put("echo.wasm.tmp", b"half of a plugin");

    add(&rig, Some(&picked)).expect("added");

    assert_eq!(fs::read(rig.folder().join("echo.wasm")).expect("installed"), bytes);
    assert_eq!(names_in(&rig.folder()), vec!["echo.wasm"]);
}
