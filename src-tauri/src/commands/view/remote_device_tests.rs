//! Tests of viewing a file of a paired device (see `devices/fixtures.rs`) with `remote_view_open`: the file is read over the
//! device link into the viewer's private copy, as a file of a server is.

use pairpane_core::model::ViewKind;
use tauri::async_runtime::block_on;

use super::*;
use crate::commands::devices::fixtures::Rig;

#[test]
fn a_file_of_a_device_opens_in_the_viewer_under_its_own_name() {
    let rig = Rig::new();
    rig.peer_shares_photos();
    let site = rig.site();
    let viewer = Viewer::default();

    let opened = block_on(viewer.open_server_file(&rig.remotes, site, "/Photos".to_owned(), "a.txt".to_owned()))
        .expect("opened");

    assert_eq!(opened.name, "a.txt");
    assert_eq!(opened.size, 22);
    assert_eq!(opened.kind, ViewKind::Text);
    assert_eq!(
        block_on(viewer.bytes(opened.session, 0, 64)).expect("read"),
        b"hello from the device\n"
    );
}
