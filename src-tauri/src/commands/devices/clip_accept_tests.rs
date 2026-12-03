//! Tests of the commands for which devices may send their clipboard here: the app's real link towards a paired device.

use pairpane_core::model::IpcErrorCode;
use tauri::async_runtime::block_on;

use super::clip_accept::{accepts, set_accepts};
use super::convert_tests::NODE_ID;
use super::fixtures::Rig;

#[test]
fn a_device_that_was_just_paired_is_accepted() {
    let rig = Rig::new();

    assert!(block_on(accepts(rig.app.clone(), rig.peer_id())).expect("answered"));
}

#[test]
fn turning_a_device_off_and_on_is_remembered() {
    let rig = Rig::new();

    block_on(set_accepts(rig.app.clone(), rig.peer_id(), false)).expect("turned off");
    assert!(!block_on(accepts(rig.app.clone(), rig.peer_id())).expect("answered"));

    block_on(set_accepts(rig.app.clone(), rig.peer_id(), true)).expect("turned on");
    assert!(block_on(accepts(rig.app.clone(), rig.peer_id())).expect("answered"));
}

#[test]
fn a_device_that_is_not_paired_is_not_found_to_read_or_to_change() {
    let rig = Rig::new();
    let stranger = NODE_ID.parse().expect("a node id");

    let read = block_on(accepts(rig.app.clone(), stranger)).expect_err("refused");
    let change = block_on(set_accepts(rig.app.clone(), stranger, false)).expect_err("refused");

    assert_eq!(
        (read.code(), change.code()),
        (IpcErrorCode::NotFound, IpcErrorCode::NotFound)
    );
}
