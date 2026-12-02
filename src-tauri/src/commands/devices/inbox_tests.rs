//! Tests of the setting of the Inbox: the picker is answered by a fake of the dialog (see `fixtures.rs`), the link is the
//! app's real one on loopback, and the setting is read back from what the link and the sharing file say.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use pairpane_core::model::{InboxSetting, IpcErrorCode};
use tauri::async_runtime::block_on;
use tempfile::TempDir;

use super::LinkService;
use super::fixtures::{Answers, loopback};
use super::inbox::{choose_inbox, inbox, reset_inbox};
use crate::error::CommandError;

/// A service that has not started, with its data folder and the folder of the default Inbox (neither made).
struct Setup {
    area: TempDir,
    service: LinkService,
}

impl Setup {
    fn new() -> Self {
        let area = tempfile::tempdir().expect("folder");
        let service = Self::service_on(area.path());

        Self { area, service }
    }

    /// A service on the data folder of this setup, as the app has one after a restart.
    fn service_on(area: &Path) -> LinkService {
        LinkService::with_setup(Some(area.join("data")), "Desk".to_owned(), loopback).with_inbox(area.join("Pairpane"))
    }

    fn data(&self) -> PathBuf {
        self.area.path().join("data")
    }

    fn default_inbox(&self) -> String {
        self.area.path().join("Pairpane").to_string_lossy().into_owned()
    }

    /// A folder to choose.
    fn folder(&self, name: &str) -> PathBuf {
        let folder = self.area.path().join(name);
        std::fs::create_dir_all(&folder).expect("folder");

        folder
    }

    fn choose(&self, folder: Option<&Path>) -> Result<Option<InboxSetting>, CommandError> {
        block_on(choose_inbox(
            &self.service,
            Answers::picking_inbox(folder.map(Path::to_owned)),
        ))
    }

    fn setting(&self) -> InboxSetting {
        block_on(inbox(&self.service)).expect("a setting")
    }
}

fn said(error: &CommandError) -> String {
    serde_json::to_value(error).expect("json")["message"]
        .as_str()
        .expect("a text")
        .to_owned()
}

fn chosen(path: &Path) -> InboxSetting {
    InboxSetting {
        path: Some(path.to_string_lossy().into_owned()),
        chosen: true,
    }
}

#[test]
fn the_inbox_is_the_default_until_chosen() {
    let setup = Setup::new();

    // Looking starts nothing and makes nothing: no link, no data folder, no Inbox.
    assert_eq!(
        setup.setting(),
        InboxSetting {
            path: Some(setup.default_inbox()),
            chosen: false
        }
    );
    assert!(setup.service.running().is_none());
    assert!(!setup.data().exists());
    assert!(!Path::new(&setup.default_inbox()).exists());

    // A chosen one is what a service that has not started yet says too, from the sharing file.
    let folder = setup.folder("Received");
    assert_eq!(setup.choose(Some(&folder)).expect("chosen"), Some(chosen(&folder)));
    assert_eq!(setup.setting(), chosen(&folder));

    let restarted = Setup::service_on(setup.area.path());
    assert!(restarted.running().is_none());
    assert_eq!(block_on(inbox(&restarted)).expect("a setting"), chosen(&folder));
}

#[test]
fn choosing_opens_the_picker_and_cancel_changes_nothing() {
    let setup = Setup::new();
    let before = setup.setting();

    let cancelled = Answers::picking_inbox(None);
    let outcome = block_on(choose_inbox(&setup.service, cancelled.clone())).expect("no error");

    assert_eq!(outcome, None);
    assert_eq!(cancelled.inbox_pickers.load(Ordering::SeqCst), 1);
    assert_eq!(cancelled.pickers.load(Ordering::SeqCst), 0);
    assert_eq!(setup.setting(), before);
    assert!(setup.service.running().is_none(), "a cancelled picker starts nothing");

    let folder = setup.folder("Received");
    let picked = Answers::picking_inbox(Some(folder.clone()));
    let outcome = block_on(choose_inbox(&setup.service, picked.clone())).expect("chosen");

    assert_eq!(outcome, Some(chosen(&folder)));
    assert_eq!(picked.inbox_pickers.load(Ordering::SeqCst), 1);
    assert_eq!(setup.setting(), chosen(&folder));
    assert!(setup.service.running().is_some());
}

#[test]
fn a_link_or_the_data_folder_is_refused_as_the_inbox() {
    let setup = Setup::new();
    let good = setup.folder("Received");
    setup.choose(Some(&good)).expect("chosen");

    let file = setup.area.path().join("a-file");
    std::fs::write(&file, b"x").expect("file");
    let mut refused = vec![
        file,
        setup.area.path().join("missing"),
        PathBuf::from("relative/folder"),
        setup.data(),
        setup.data().join("inside"),
    ];
    // Where a device would make startup files of the user: the home folder, what holds it, a disk root.
    if let Some(home) = std::env::home_dir().filter(|home| home.is_dir()) {
        refused.extend(home.ancestors().map(Path::to_owned));
    }
    #[cfg(unix)]
    {
        let link = setup.area.path().join("a-link");
        std::os::unix::fs::symlink(&good, &link).expect("link");
        refused.push(link);
    }

    for folder in refused {
        let error = setup.choose(Some(&folder)).expect_err("refused");

        assert_eq!(error.code(), IpcErrorCode::InvalidInput, "{folder:?}");
        assert_eq!(said(&error), "That folder cannot be the Inbox.", "{folder:?}");
        assert_eq!(setup.setting(), chosen(&good), "{folder:?}");
    }
}

#[test]
fn reset_goes_back_to_the_default() {
    let setup = Setup::new();
    let folder = setup.folder("Received");
    setup.choose(Some(&folder)).expect("chosen");

    let reset = block_on(reset_inbox(&setup.service)).expect("reset");

    assert_eq!(
        reset,
        InboxSetting {
            path: Some(setup.default_inbox()),
            chosen: false
        }
    );
    assert_eq!(setup.setting(), reset);

    // The next start reads the default from the file too, and a reset when nothing was chosen changes nothing.
    let restarted = Setup::service_on(setup.area.path());
    assert_eq!(block_on(inbox(&restarted)).expect("a setting"), reset);
    assert_eq!(block_on(reset_inbox(&setup.service)).expect("reset"), reset);
}

#[test]
fn a_folder_with_files_in_it_becomes_the_inbox_only_when_the_user_says_so() {
    let setup = Setup::new();
    let before = setup.setting();
    let full = setup.folder("Documents");
    std::fs::write(full.join("secret.txt"), b"x").expect("file");

    // Declined: nothing changed, and the link was not even started for it.
    let declined = Answers::picking_inbox_asked(full.clone(), false);
    let error = block_on(choose_inbox(&setup.service, declined.clone())).expect_err("declined");

    assert_eq!(error.code(), IpcErrorCode::Forbidden);
    assert_eq!(said(&error), "The Inbox was not changed.");
    assert_eq!(declined.inbox_questions.load(Ordering::SeqCst), 1);
    assert_eq!(setup.setting(), before);
    assert!(setup.service.running().is_none());

    // Allowed: it is the Inbox, and what is in it stays where it is.
    let allowed = Answers::picking_inbox_asked(full.clone(), true);
    let chosen_now = block_on(choose_inbox(&setup.service, allowed.clone())).expect("chosen");

    assert_eq!(chosen_now, Some(chosen(&full)));
    assert_eq!(allowed.inbox_questions.load(Ordering::SeqCst), 1);
    assert_eq!(setup.setting(), chosen(&full));
    assert!(full.join("secret.txt").is_file());
}

#[test]
fn a_folder_with_nothing_in_it_becomes_the_inbox_without_a_question_and_a_declined_one_keeps_the_old_inbox() {
    let setup = Setup::new();
    let empty = setup.folder("Received");
    let asked = Answers::picking_inbox_asked(empty.clone(), false);

    // The answer would be no, but an empty folder is not asked about.
    assert_eq!(
        block_on(choose_inbox(&setup.service, asked.clone())).expect("chosen"),
        Some(chosen(&empty))
    );
    assert_eq!(asked.inbox_questions.load(Ordering::SeqCst), 0);

    // A folder with a folder in it is one with files in it, and a no leaves the Inbox where it was.
    let other = setup.folder("Other");
    std::fs::create_dir(other.join("inner")).expect("folder");
    let declined = Answers::picking_inbox_asked(other, false);

    assert!(block_on(choose_inbox(&setup.service, declined.clone())).is_err());
    assert_eq!(declined.inbox_questions.load(Ordering::SeqCst), 1);
    assert_eq!(setup.setting(), chosen(&empty));
}
