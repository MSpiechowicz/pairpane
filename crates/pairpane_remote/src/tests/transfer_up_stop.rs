//! An upload that goes wrong or is stopped, over real SFTP: a server that does not answer, a connection that is lost, a
//! site that is closed. Whatever happens, nothing of this computer is lost and no open handle is left on the server; a file
//! that was not put in place is not left under its name or under a temporary one (as far as a server that can be reached
//! can be told to remove it).

use std::fs;
use std::sync::atomic::Ordering;
use std::time::Duration;

use pairpane_core::model::{ControlAction, JobId, OpKind, Outcome};
use pretty_assertions::assert_eq;

use super::down_rig::{Rig, tree};
use super::transfer_fs::pattern;
use super::up_rig::{assert_server_tree, assert_server_tree_eventually};
use crate::test_server::Settings;

/// A server that does not answer WRITE until it is told to.
fn stalling() -> Settings {
    Settings {
        stall_writes: true,
        ..Settings::default()
    }
}

#[test]
fn a_cancel_ends_an_upload_the_server_does_not_answer_and_leaves_nothing() {
    let mut rig = Rig::new(stalling());

    fs::create_dir_all(rig.on_server("data")).expect("folder");

    let big = rig.put_local("stuck.bin", &pattern(1_000_000));
    let job = rig.start(rig.upload_request(OpKind::Copy, "/data", &["stuck.bin"]));

    rig.wait_for_writes(1);

    rig.cancel_promptly(job);

    assert!(big.exists());

    // The server answers again: what it was asked is answered, and then the file and the probe are removed.
    rig.h.server.counts.release_writes();
    assert_server_tree_eventually(&rig.h, "data", &[]);
    rig.no_handles_left();
}

/// A move of a big file and a small one, started on a server that does not answer WRITE: the job is in the big file, with
/// writes held back, when this returns.
fn stuck_in_the_first_of_two(rig: &mut Rig) -> JobId {
    fs::create_dir_all(rig.on_server("data")).expect("folder");
    rig.put_local("big.bin", &pattern(3_000_000));
    rig.put_local("next.txt", b"next");

    let job = rig.start(rig.upload_request(OpKind::Move, "/data", &["big.bin", "next.txt"]));

    rig.wait_for_writes_ahead(16);

    job
}

#[test]
fn a_connection_lost_in_the_middle_of_a_file_fails_that_item_and_the_next_one_reconnects() {
    let mut rig = Rig::new(stalling());
    let job = stuck_in_the_first_of_two(&mut rig);

    rig.h.server.drop_connections();
    rig.h.server.counts.release_writes();

    let ended = rig.ended(job);

    assert_eq!(ended.outcome, Outcome::Done);
    assert_eq!(ended.failed(), ["big.bin"]);
    assert_eq!(
        rig.local_tree(),
        ["big.bin"],
        "the one that failed stays, the other was moved"
    );
    assert_eq!(fs::read(rig.on_server("data/next.txt")).expect("file"), b"next");
    assert_server_tree_eventually(&rig.h, "data", &["next.txt"]);
    assert_eq!(rig.h.server.counts.connections.load(Ordering::Relaxed), 2);
    rig.no_handles_left();
}

#[test]
fn a_site_closed_in_the_middle_of_a_job_fails_it_promptly_and_loses_nothing() {
    let mut rig = Rig::new(stalling());
    let job = stuck_in_the_first_of_two(&mut rig);
    rig.close_site_promptly(job);

    assert_eq!(rig.local_tree(), ["big.bin", "next.txt"], "nothing was removed");
    assert!(
        !tree(&rig.on_server("data"))
            .iter()
            .any(|name| name == "next.txt" || name == "big.bin"),
        "nothing is in place under its name"
    );
    assert_eq!(
        rig.h.server.counts.connections.load(Ordering::Relaxed),
        1,
        "the clean-up does not open the closed site again"
    );
    rig.no_handles_left();
}

#[test]
fn a_paused_upload_longer_than_the_idle_time_goes_on_over_the_same_connection() {
    let mut rig = Rig::idling(stalling(), Duration::from_millis(200));

    fs::create_dir_all(rig.on_server("data")).expect("folder");
    rig.put_local("big.bin", &pattern(3_000_000));

    let job = rig.start(rig.upload_request(OpKind::Copy, "/data", &["big.bin"]));

    // The file is open and being written: the server holds the writes back. Pausing, and then letting them through, stops
    // the job at its next checkpoint, in the middle of the file.
    rig.wait_for_writes_ahead(16);
    rig.control(job, ControlAction::Pause);
    rig.h.server.counts.release_writes();

    rig.resumed_after_a_long_pause(job);

    assert!(fs::read(rig.on_server("data/big.bin")).expect("file") == pattern(3_000_000));
    assert_server_tree(&rig.h, "data", &["big.bin"]);
    rig.no_handles_left();
}
