//! Tests of `ops_remote` as an upload: what is refused before any job exists, and the job a connected server is given.

use pairpane_core::model::{IpcErrorCode, OpKind, Outcome, SiteId};

use super::remote_tests::{folder, refused, refuses_other_kinds, refuses_without_a_connected_site, send, server};
use super::tests::{added_job, running, wait_for_end};
use super::*;
use crate::commands::remote::Remotes;
use crate::commands::remote::fixtures::Fixture;
use crate::commands::testing::{folder_with, root};

/// `ops_remote` as the page calls it for an upload of the `list` from the folder `from` into `dir` of the `site`.
fn upload(
    ops: &Ops,
    remotes: &Remotes,
    kind: OpKind,
    from: &str,
    (site, dir): (SiteId, &str),
    list: &[&str],
) -> CommandResult<JobId> {
    send(ops, remotes, kind, folder(from), server(site, dir), list)
}

#[test]
fn an_upload_is_queued_and_the_job_ends_with_the_files_on_the_server() {
    let fixture = Fixture::new();
    let site = fixture.site();

    for (kind, dir) in [(OpKind::Copy, "copied"), (OpKind::Move, "moved")] {
        let (ops, _target, events) = running();
        let (_source, from) = folder_with(&[("notes.txt", b"twelve bytes"), ("other.txt", b"more")]);
        let on_server = fixture.server.root.path().join(dir);

        std::fs::create_dir_all(&on_server).expect("the server folder");

        let id = upload(
            &ops,
            &fixture.remotes,
            kind,
            &from,
            (site, &format!("/{dir}")),
            &["notes.txt", "other.txt", "notes.txt"],
        )
        .expect("queued");

        assert_eq!(wait_for_end(&events), Outcome::Done, "{kind:?}");

        let job = added_job(&events, id);
        assert_eq!(job.kind, kind);
        let remote = job.remote.expect("the job names its server");
        assert_eq!((remote.site, remote.dir.as_str()), (site, format!("/{dir}").as_str()));

        assert_eq!(
            std::fs::read(on_server.join("notes.txt")).expect("file"),
            b"twelve bytes"
        );
        assert_eq!(std::fs::read(on_server.join("other.txt")).expect("file"), b"more");

        // A copy leaves the originals; a move takes them.
        let kept = std::path::Path::new(&from).join("notes.txt").exists();
        assert_eq!(kept, kind == OpKind::Copy, "{kind:?}");
        assert_eq!(std::path::Path::new(&from).join("other.txt").exists(), kept, "{kind:?}");
    }
}

#[test]
fn only_a_copy_or_a_move_goes_up_to_a_server() {
    refuses_other_kinds(|site| (folder(&root()), server(site, "/")));
}

#[test]
fn a_bad_server_folder_is_invalid_input() {
    let (ops, _target, _events) = running();
    let fixture = Fixture::new();
    let site = fixture.site();
    let (_source, from) = folder_with(&[("a", b"x")]);

    for dir in ["", "relative", "/a/../b", "/a//b", "/a/", "/nul\0"] {
        let result = upload(&ops, &fixture.remotes, OpKind::Copy, &from, (site, dir), &["a"]);

        assert_eq!(refused(result), IpcErrorCode::InvalidInput, "{dir:?}");
    }
}

#[test]
fn a_name_that_is_not_a_plain_local_name_is_invalid_input() {
    let (ops, _target, _events) = running();
    let fixture = Fixture::new();
    let site = fixture.site();
    let (_source, from) = folder_with(&[("a", b"x")]);
    let long = "x".repeat(70_000);

    for bad in [
        &[][..],
        &[""],
        &["."],
        &[".."],
        &["a/b"],
        &["a\\..\\..\\x"],
        &["..."],
        &["D:"],
        &["a::$DATA"],
        &["ok", "back\\slash"],
        &["/etc"],
        &["nul\0"],
        &[long.as_str()],
    ] {
        let result = upload(&ops, &fixture.remotes, OpKind::Copy, &from, (site, "/"), bad);

        assert_eq!(refused(result), IpcErrorCode::InvalidInput, "{:?}", bad.len());
    }
}

#[test]
fn a_missing_or_unresolvable_local_folder_is_invalid_input() {
    let (ops, _target, _events) = running();
    let fixture = Fixture::new();
    let site = fixture.site();

    for from in ["", "relative/folder"] {
        let result = upload(&ops, &fixture.remotes, OpKind::Copy, from, (site, "/"), &["a"]);

        assert_eq!(refused(result), IpcErrorCode::InvalidInput, "{from:?}");
    }
}

#[test]
fn without_a_pool_or_a_connected_site_an_upload_refuses_with_a_fixed_error() {
    let (_source, from) = folder_with(&[("a", b"x")]);

    refuses_without_a_connected_site(|site| (folder(&from), server(site, "/")));
}
