//! Tests of the saved connections when their file cannot be used, when there is no place or no keychain, and of the one
//! place for commands. The commands that work are `saved_tests.rs`.

use std::fs;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

use pairpane_core::archive::Password;
use pairpane_core::model::{IpcErrorCode, SavedSite, SavedSiteInput};
use pairpane_remote::{KeychainError, MemoryMode, PasswordStore};
use tauri::async_runtime::block_on;

use super::fixtures::{Kept, plain, refusal};
use super::saved::Saved;

#[test]
fn a_file_that_cannot_be_used_is_told_in_the_list_and_never_changed() {
    let newer = br#"{"version":3,"sites":[]}"#.to_vec();
    let cases: [(&str, Vec<u8>); 4] = [
        ("damaged", b"not json".to_vec()),
        ("damaged", br#"{"version":1,"sites":[],"extra":1}"#.to_vec()),
        ("damaged", vec![b' '; 64 * 1024 + 1]),
        ("newer", newer),
    ];

    for (which, bytes) in cases {
        let kept = Kept::new();

        fs::write(kept.file(), &bytes).expect("written");

        let listed = block_on(kept.saved.list()).expect("listed");
        let problem = listed.problem.expect("a problem");

        assert!(listed.sites.is_empty());
        assert!(
            problem.contains(if which == "newer" { "newer version" } else { "damaged" }),
            "{problem}"
        );

        let id = "0123456789abcdef0123456789abcdef".to_owned();
        let forget = block_on(kept.saved.forget(id.clone()));
        let save = block_on(kept.saved.save(plain("Work")));
        let edit = block_on(kept.saved.save(SavedSiteInput {
            id: Some(id),
            ..plain("Work")
        }));

        for result in [forget, save.map(|_| ()), edit.map(|_| ())] {
            assert_eq!(refusal(result, &kept), (IpcErrorCode::Io, problem.clone()));
        }

        assert_eq!(fs::read(kept.file()).expect("file"), bytes);
        assert!(kept.passwords.calls().is_empty());
        assert_eq!(
            fs::read_dir(kept.config.path()).expect("folder").count(),
            1,
            "no temporary file"
        );
    }
}

#[cfg(unix)]
#[test]
fn a_link_or_a_pipe_in_place_of_the_file_is_a_damaged_file_that_is_not_waited_for() {
    let kept = Kept::new();
    let elsewhere = tempfile::tempdir().expect("folder");
    let real = elsewhere.path().join("real.json");

    fs::write(&real, r#"{"version":1,"sites":[]}"#).expect("written");
    std::os::unix::fs::symlink(&real, kept.file()).expect("link");

    let problem = block_on(kept.saved.list()).expect("listed").problem.expect("a problem");

    assert!(problem.contains("damaged"), "{problem}");
    assert_eq!(
        refusal(block_on(kept.saved.save(plain("Work"))), &kept),
        (IpcErrorCode::Io, problem.clone())
    );
    assert_eq!(fs::read_to_string(&real).expect("real"), r#"{"version":1,"sites":[]}"#);

    fs::remove_file(kept.file()).expect("unlinked");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(kept.file())
            .status()
            .expect("mkfifo")
            .success()
    );

    let started = std::time::Instant::now();

    assert_eq!(block_on(kept.saved.list()).expect("listed").problem, Some(problem));
    assert!(block_on(kept.saved.save(plain("Work"))).is_err());
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
}

#[test]
fn without_a_settings_folder_nothing_can_be_kept_and_the_list_says_so() {
    let passwords = Arc::new(pairpane_remote::MemoryPasswords::new());
    let saved = Saved::new(None, passwords.clone());
    let listed = block_on(saved.list()).expect("listed");

    assert!(listed.sites.is_empty());
    assert_eq!(
        listed.problem.as_deref(),
        Some("There is no place to keep saved connections on this system.")
    );
    assert!(listed.keychain);

    let refused = [
        block_on(saved.save(plain("Work"))).map(|_| ()),
        block_on(saved.forget("0123456789abcdef0123456789abcdef".to_owned())),
    ];

    for result in refused {
        assert_eq!(result.expect_err("refused").code(), IpcErrorCode::Unsupported);
    }

    assert!(passwords.calls().is_empty());
}

#[test]
fn a_system_without_a_keychain_says_so_in_the_list() {
    let kept = Kept::new();

    kept.passwords.set_mode(MemoryMode::Unavailable);

    assert!(!block_on(kept.saved.list()).expect("listed").keychain);
}

/// A keychain that holds the first call of `available` until the test lets it go.
struct Gate {
    entered: Mutex<Sender<()>>,
    release: Mutex<Receiver<()>>,
}

impl PasswordStore for Gate {
    fn available(&self) -> bool {
        self.entered.lock().expect("lock").send(()).expect("entered");
        let _ = self.release.lock().expect("lock").recv();

        true
    }

    fn get(&self, _site: &SavedSite) -> Result<Option<Password>, KeychainError> {
        Ok(None)
    }

    fn set(&self, _site: &SavedSite, _password: &Password) -> Result<(), KeychainError> {
        Ok(())
    }

    fn delete(&self, _site: &SavedSite) -> Result<(), KeychainError> {
        Ok(())
    }
}

#[test]
fn a_second_command_while_one_is_in_flight_is_busy() {
    let config = tempfile::tempdir().expect("folder");
    let (entered, waiting) = channel();
    let (release, released) = channel();
    let gate = Gate {
        entered: Mutex::new(entered),
        release: Mutex::new(released),
    };
    let saved = Arc::new(Saved::new(Some(config.path().join("sites.json")), Arc::new(gate)));
    let first = std::thread::spawn({
        let saved = Arc::clone(&saved);

        move || block_on(saved.list())
    });

    waiting.recv().expect("the first is in the keychain");

    let busy = "The saved connections are busy; try again shortly.";

    for result in [
        block_on(saved.list()).map(|_| ()),
        block_on(saved.save(plain("Work"))).map(|_| ()),
        block_on(saved.forget("0123456789abcdef0123456789abcdef".to_owned())),
    ] {
        let error = result.expect_err("busy");

        assert_eq!(error.code(), IpcErrorCode::Busy);
        assert_eq!(serde_json::to_value(&error).expect("json")["message"], busy);
    }

    drop(release);
    first.join().expect("thread").expect("listed");
    block_on(saved.save(plain("Work"))).expect("a place is free again");
}
