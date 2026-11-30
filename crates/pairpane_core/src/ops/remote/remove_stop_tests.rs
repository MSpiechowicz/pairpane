//! A deletion that goes wrong or is stopped: a connection that fails, a server that is gone, a cancel, a pause. A removal
//! that is lost is never asked again, and a cancel stops before the next one.

use std::io::ErrorKind;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender};
use std::time::Duration;

use pretty_assertions::assert_eq;

use crate::model::{ControlAction, JobId, JobPhase, Outcome};

use super::super::Request;
use super::super::testing::{Ended, Rig, tree};
use super::down_chain_tests::gate;
use super::remove_tests::delete;
use super::testing::{Fake, Switches, failure, remove, said};

/// A server with the files `a`, `b`, `c` and `d`.
fn four_files() -> Arc<Fake> {
    let server = Fake::new();
    for name in ["a", "b", "c", "d"] {
        server.put(name, name.as_bytes());
    }

    server
}

/// Starts `request`, cancels the job once the server holds a call (`stopped` hears it), lets the call go on (`go`) and
/// waits for the end of the job.
pub(super) fn cancelled_at_gate(rig: &mut Rig, request: Request, (stopped, go): (&Receiver<()>, &Sender<()>)) -> Ended {
    let job: JobId = rig.start(request);

    stopped
        .recv_timeout(Duration::from_secs(10))
        .expect("the server reached the moment");
    rig.engine.control(job, ControlAction::Cancel).expect("known job");
    go.send(()).expect("the server waits");

    rig.wait_ended(job)
}

/// A deletion of `names` from the root of `server`, cancelled when the server holds the call that `hold` hooks (it is given
/// the hook).
fn cancelled_when_held(
    server: &Arc<Fake>,
    names: &[&str],
    hold: impl FnOnce(&mut Switches, Arc<dyn Fn() + Send + Sync>),
) -> Ended {
    let (hook, stopped, go) = gate();

    server.switch(|switches| hold(switches, hook));

    cancelled_at_gate(&mut Rig::new(), remove(server, "/", names), (&stopped, &go))
}

#[test]
fn a_removal_that_is_lost_is_not_asked_again_and_the_item_may_still_be_there() {
    for kind in [ErrorKind::ConnectionAborted, ErrorKind::TimedOut] {
        let server = four_files();
        server.switch(|switches| switches.remove_errors = [Some(kind)].into());

        let ended = delete(&server, &["a", "b"]);

        assert_eq!(ended.outcome, Outcome::Done, "{kind:?}");
        assert_eq!(server.removes(), 2, "{kind:?}: one asked for each, none twice");
        assert_eq!(said(&ended).len(), 1, "{kind:?}");
        assert!(said(&ended)[0].starts_with("It may still be on the server"), "{kind:?}");
        assert_eq!(ended.errors[0].path, "a", "{kind:?}");
        assert_eq!(tree(&server.at("")), ["a", "c", "d"], "{kind:?}");
    }
}

#[test]
fn a_server_that_is_gone_fails_the_job_and_the_next_item_is_not_tried() {
    let server = four_files();
    server.switch(|switches| switches.remove_errors = [Some(ErrorKind::NotConnected)].into());

    let ended = delete(&server, &["a", "b"]);

    assert!(matches!(ended.outcome, Outcome::Failed { .. }), "{:?}", ended.outcome);
    assert_eq!(server.removes(), 1);
    assert_eq!(tree(&server.at("")), ["a", "b", "c", "d"]);
}

#[test]
fn three_items_in_a_row_that_get_no_answer_fail_the_job() {
    for kind in [
        ErrorKind::TimedOut,
        ErrorKind::ConnectionAborted,
        ErrorKind::ConnectionRefused,
    ] {
        let server = four_files();
        server.switch(|switches| switches.remove_errors = [Some(kind); 3].into());

        let ended = delete(&server, &["a", "b", "c", "d"]);

        assert_eq!(failure(&ended), "the server stopped answering", "{kind:?}");
        assert_eq!(ended.errors.len(), 3, "{kind:?}");
        assert_eq!(server.removes(), 3, "{kind:?}: the fourth is not tried");
        assert_eq!(tree(&server.at("")), ["a", "b", "c", "d"], "{kind:?}");
    }
}

#[test]
fn the_server_that_stopped_answering_deep_in_a_tree_is_reported_once_and_not_at_each_folder_above() {
    let server = Fake::new();
    for name in ["f1", "f2", "f3"] {
        server.put(&format!("a/b/c/{name}"), b"x");
    }
    server.switch(|switches| switches.remove_errors = [Some(ErrorKind::TimedOut); 3].into());

    let ended = delete(&server, &["a"]);

    assert_eq!(failure(&ended), "the server stopped answering");
    assert_eq!(
        ended.errors.len(),
        3,
        "{:?}: the three files, and no folder above them",
        said(&ended)
    );
    assert!(
        ended.errors.iter().all(|item| item.path.starts_with("a/b/c/f")),
        "{:?}",
        ended.errors
    );
    assert_eq!(server.removes(), 3);
}

#[test]
fn an_answer_between_the_failures_starts_the_count_again() {
    let server = four_files();
    let lost = Some(ErrorKind::ConnectionAborted);
    server.switch(|switches| switches.remove_errors = [lost, lost, None, lost].into());

    let ended = delete(&server, &["a", "b", "c", "d"]);

    assert_eq!(ended.outcome, Outcome::Done);
    assert_eq!(ended.errors.len(), 3);
    assert_eq!(
        tree(&server.at("")),
        ["a", "b", "d"],
        "only c was removed, and d failed alone"
    );
}

#[test]
fn a_cancel_during_a_removal_is_heard_before_the_next_one() {
    let server = four_files();

    let ended = cancelled_when_held(&server, &["a", "b", "c"], |switches, hook| {
        switches.after_remove = Some(hook)
    });

    assert_eq!(ended.outcome, Outcome::Cancelled);
    assert_eq!(said(&ended), Vec::<String>::new(), "nothing went wrong");
    assert_eq!(server.removes(), 1);
    assert_eq!(tree(&server.at("")), ["b", "c", "d"]);
}

#[test]
fn a_cancelled_deletion_keeps_the_folders_it_did_not_get_to() {
    let server = Fake::new();
    server.put("d/e/a.txt", b"a");

    let ended = cancelled_when_held(&server, &["d"], |switches, hook| switches.after_remove = Some(hook));

    assert_eq!(ended.outcome, Outcome::Cancelled);
    assert_eq!(
        tree(&server.at("")),
        ["d/", "d/e/"],
        "no folder is removed once cancelled"
    );
    assert_eq!(server.rmdirs(), 0);
}

#[test]
fn a_cancel_while_a_folder_is_listed_ends_the_job_with_nothing_removed() {
    let server = Fake::new();
    server.put("d/a.txt", b"a");

    let ended = cancelled_when_held(&server, &["d"], |switches, hook| switches.at_listing = Some((1, hook)));

    assert_eq!(ended.outcome, Outcome::Cancelled);
    assert_eq!((server.removes(), server.rmdirs()), (0, 0));
    assert_eq!(tree(&server.at("")), ["d/", "d/a.txt"]);
}

/// Starts a deletion of `a` and `b` that is paused as it comes to the removals.
fn paused_before_removing() -> (Rig, Arc<Fake>, crate::model::JobId) {
    let server = four_files();
    let mut rig = Rig::paused_in(JobPhase::Removing);
    let job = rig.start(remove(&server, "/", &["a", "b"]));

    rig.wait(|event| matches!(event, crate::model::OpsEvent::Paused { paused: true, .. }));

    (rig, server, job)
}

#[test]
fn a_deletion_that_is_paused_removes_nothing_and_goes_on_when_resumed() {
    let (mut rig, server, job) = paused_before_removing();

    rig.drain();
    assert_eq!(server.removes(), 0, "nothing is removed while it is paused");

    rig.engine.control(job, ControlAction::Resume).expect("known job");
    let ended: Ended = rig.wait_ended(job);

    assert_eq!(ended.outcome, Outcome::Done);
    assert_eq!(tree(&server.at("")), ["c", "d"]);
}

#[test]
fn a_deletion_that_is_paused_and_then_cancelled_removes_nothing() {
    let (mut rig, server, job) = paused_before_removing();

    rig.engine.control(job, ControlAction::Cancel).expect("known job");
    let ended = rig.wait_ended(job);

    assert_eq!(ended.outcome, Outcome::Cancelled);
    assert_eq!(server.removes(), 0);
    assert_eq!(tree(&server.at("")), ["a", "b", "c", "d"]);
}
