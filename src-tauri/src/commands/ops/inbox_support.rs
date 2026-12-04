//! What the tests that copy into the Inbox of a paired device share: the folder listing, the waits for jobs and a device whose
//! Inbox already holds a file.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use pairpane_core::model::{JobId, OpsEvent, Outcome, SiteId};
use tauri::async_runtime::block_on;

use super::Ops;
use super::remote::Uploads;
use super::tests::received;
use crate::commands::devices::fixtures::Rig;
use crate::error::CommandResult;

/// The names in `dir`, sorted; none for a folder that is not there.
pub(in crate::commands) fn names_in(dir: &Path) -> Vec<String> {
    let mut found: Vec<String> = std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    found.sort();

    found
}

/// How many jobs were announced.
pub(in crate::commands) fn added(events: &Arc<Mutex<Vec<OpsEvent>>>) -> usize {
    received(events)
        .iter()
        .filter(|event| matches!(event, OpsEvent::Added { .. }))
        .count()
}

/// Waits (up to 20 seconds) until `count` jobs have ended, and answers how each ended.
pub(in crate::commands) fn wait_for_ends(events: &Arc<Mutex<Vec<OpsEvent>>>, count: usize) -> Vec<Outcome> {
    let deadline = Instant::now() + Duration::from_secs(20);

    loop {
        let ended: Vec<Outcome> = received(events)
            .into_iter()
            .filter_map(|event| match event {
                OpsEvent::Ended { outcome, .. } => Some(outcome),
                _ => None,
            })
            .collect();
        if ended.len() >= count {
            return ended;
        }
        assert!(Instant::now() < deadline, "the jobs ended");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A device whose Inbox holds `a.txt` (with the content `old`), and a site connected to it, and the Inbox.
pub(in crate::commands) fn rig_with_an_old_file() -> (Rig, SiteId, PathBuf) {
    let rig = Rig::new();
    let site = rig.site();
    let inbox = rig.area.path().join("inbox");
    std::fs::create_dir_all(&inbox).expect("the Inbox");
    std::fs::write(inbox.join("a.txt"), b"old").expect("file");

    (rig, site, inbox)
}

/// The copies of `groups` into the folder `dir` of the device `site` of `rig`, queued as the clipboard queues them.
pub(in crate::commands) fn upload_to(
    ops: &Ops,
    rig: &Rig,
    site: SiteId,
    dir: &str,
    groups: Vec<(String, Vec<String>)>,
) -> CommandResult<Vec<JobId>> {
    let uploads = Uploads::check(dir, groups)?;
    let fs = block_on(rig.remotes.fs_of(site))?;

    ops.queue_uploads(fs, uploads)
}
