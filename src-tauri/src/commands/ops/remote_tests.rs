//! Tests of `ops_remote`: what is refused before any job exists, and a download from a server in this process. The
//! upload has its own tests.

use std::io;
use std::sync::atomic::AtomicBool;

use pairpane_core::model::{IpcErrorCode, OpKind, Outcome, SiteId, TransferPlace};
use pairpane_core::ops::{MOVE_NEEDS_EXACT, MOVE_NEEDS_SECURE};
use pairpane_core::vfs::{RemoteEntry, RemoteFs, RemoteMeta, RemotePath};
use tauri::async_runtime::block_on;

use super::remote::Plan;
use super::tests::{added_job, received, running, wait_for_end};
use super::*;
use crate::commands::remote::Remotes;
use crate::commands::remote::fixtures::{Fixture, without_pool};
use crate::commands::testing::{elsewhere, names, root};

pub(super) fn folder(path: &str) -> TransferPlace {
    TransferPlace::Folder { path: path.to_owned() }
}

pub(super) fn server(site: SiteId, dir: &str) -> TransferPlace {
    TransferPlace::Remote {
        site,
        dir: dir.to_owned(),
    }
}

/// `ops_remote` as the page calls it, on the fixture's remote state.
pub(super) fn send(
    ops: &Ops,
    remotes: &Remotes,
    kind: OpKind,
    from: TransferPlace,
    to: TransferPlace,
    list: &[&str],
) -> CommandResult<JobId> {
    block_on(ops.remote(remotes, kind, from, to, names(list), false))
}

pub(super) fn refused(result: CommandResult<JobId>) -> IpcErrorCode {
    result.expect_err("refused").code()
}

#[test]
fn only_a_copy_or_a_move_goes_between_a_server_and_this_computer() {
    refuses_other_kinds(|site| (server(site, "/"), folder(&root())));
}

/// Every kind of job but a copy or a move is invalid input between the `places` a site gives.
pub(super) fn refuses_other_kinds(places: impl Fn(SiteId) -> (TransferPlace, TransferPlace)) {
    let (ops, _target, _events) = running();
    let fixture = Fixture::new();
    let site = fixture.site();

    for kind in [OpKind::Rename, OpKind::Pack, OpKind::Sync, OpKind::Extract] {
        let (from, to) = places(site);
        let result = send(&ops, &fixture.remotes, kind, from, to, &["a"]);

        assert_eq!(refused(result), IpcErrorCode::InvalidInput, "{kind:?}");
    }
}

#[test]
fn the_places_decide_the_direction_and_two_servers_or_two_folders_are_refused() {
    let (ops, _target, _events) = running();
    let fixture = Fixture::new();
    let site = fixture.site();
    let go = |from, to| send(&ops, &fixture.remotes, OpKind::Copy, from, to, &["a"]);

    assert_eq!(
        refused(go(folder(&root()), folder(&elsewhere()))),
        IpcErrorCode::InvalidInput
    );
    assert_eq!(
        refused(go(server(site, "/"), server(site, "/x"))),
        IpcErrorCode::Unsupported
    );
}

#[test]
fn a_bad_folder_or_name_is_invalid_input() {
    let (ops, _target, _events) = running();
    let fixture = Fixture::new();
    let site = fixture.site();
    let go = |dir: &str, to: &str, list: &[&str]| {
        send(
            &ops,
            &fixture.remotes,
            OpKind::Copy,
            server(site, dir),
            folder(to),
            list,
        )
    };

    for dir in ["", "relative", "/a/../b", "/a//b", "/a/", "/nul\0"] {
        assert_eq!(refused(go(dir, &root(), &["a"])), IpcErrorCode::InvalidInput, "{dir:?}");
    }
    for to in ["", "relative/folder"] {
        assert_eq!(refused(go("/", to, &["a"])), IpcErrorCode::InvalidInput, "{to:?}");
    }
    for bad in [&[][..], &[""], &["."], &[".."], &["a/b"], &["/etc"], &["nul\0"]] {
        assert_eq!(refused(go("/", &root(), bad)), IpcErrorCode::InvalidInput, "{bad:?}");
    }
    let long = "x".repeat(70_000);
    assert_eq!(refused(go("/", &root(), &[&long])), IpcErrorCode::InvalidInput);
}

#[test]
fn without_a_pool_or_a_connected_site_the_command_refuses_with_a_fixed_error() {
    refuses_without_a_connected_site(|site| (server(site, "/"), folder(&root())));
}

/// Without a pool the command is unsupported, and a site that is unknown or closed is a fixed error that does not
/// name the server, between the `places` a site gives.
pub(super) fn refuses_without_a_connected_site(places: impl Fn(SiteId) -> (TransferPlace, TransferPlace)) {
    let (ops, _target, _events) = running();
    let go = |remotes: &Remotes, site| {
        let (from, to) = places(site);
        send(&ops, remotes, OpKind::Copy, from, to, &["a"])
    };

    assert_eq!(refused(go(&without_pool(), SiteId(9))), IpcErrorCode::Unsupported);

    let fixture = Fixture::new();
    let gone = go(&fixture.remotes, SiteId(9)).expect_err("refused");
    assert_eq!(gone.code(), IpcErrorCode::Io);
    assert!(!format!("{gone:?}").contains("127.0.0.1"), "{gone:?}");

    let site = fixture.site();
    block_on(fixture.remotes.disconnect(site)).expect("closed");
    assert_eq!(refused(go(&fixture.remotes, site)), IpcErrorCode::Io);
}

#[test]
fn a_download_copies_the_file_and_the_job_is_announced_with_its_server() {
    let (ops, target, events) = running();
    let fixture = Fixture::new();
    let site = fixture.site();
    fixture.server.put("data/notes.txt", b"twelve bytes");
    fixture.server.put("data/sub/inner.txt", b"inside");
    let to = target.path().to_string_lossy().into_owned();

    let id = send(
        &ops,
        &fixture.remotes,
        OpKind::Copy,
        server(site, "/data"),
        folder(&to),
        &["notes.txt", "sub", "notes.txt"],
    )
    .expect("queued");

    assert_eq!(wait_for_end(&events), Outcome::Done);
    assert_eq!(
        std::fs::read(target.path().join("notes.txt")).expect("file"),
        b"twelve bytes"
    );
    assert_eq!(
        std::fs::read(target.path().join("sub/inner.txt")).expect("file"),
        b"inside"
    );
    let job = added_job(&events, id);
    assert_eq!(job.kind, OpKind::Copy);
    let remote = job.remote.expect("the job names its server");
    assert_eq!((remote.site, remote.dir.as_str()), (site, "/data"));
}

#[test]
fn a_download_move_removes_the_file_from_the_server() {
    let (ops, target, events) = running();
    let fixture = Fixture::new();
    let site = fixture.site();
    fixture.server.put("data/moved.txt", b"gone soon");
    let to = target.path().to_string_lossy().into_owned();

    send(
        &ops,
        &fixture.remotes,
        OpKind::Move,
        server(site, "/data"),
        folder(&to),
        &["moved.txt"],
    )
    .expect("queued");

    assert_eq!(wait_for_end(&events), Outcome::Done);
    assert_eq!(
        std::fs::read(target.path().join("moved.txt")).expect("file"),
        b"gone soon"
    );
    assert!(!fixture.server.root.path().join("data/moved.txt").exists());
}

/// A server in name only, which takes a move or not as it is told; nothing is ever read from it.
struct Gate {
    moves: bool,
    /// What a move that is not taken says.
    says: &'static str,
}

impl RemoteFs for Gate {
    fn site(&self) -> SiteId {
        SiteId(1)
    }

    fn label(&self) -> &str {
        "gate"
    }

    fn can_move(&self) -> bool {
        self.moves
    }

    fn move_refusal(&self) -> &'static str {
        self.says
    }

    fn read_dir(&self, _dir: &RemotePath, _cancel: &AtomicBool) -> io::Result<Vec<RemoteEntry>> {
        never()
    }

    fn stat(&self, _path: &RemotePath) -> io::Result<Option<RemoteMeta>> {
        never()
    }

    fn read_link(&self, _path: &RemotePath) -> io::Result<String> {
        never()
    }
}

/// The answer of a server that is asked nothing in these tests.
fn never<T>() -> io::Result<T> {
    Err(io::ErrorKind::Unsupported.into())
}

/// The checked transfer of `a` between this computer's `local` folder and "/data" on a server, down or up.
fn plan(down: bool, local: &str) -> Plan {
    let dir = RemotePath::new("/data").expect("a path");
    let names = names(&["a"]);

    if down {
        Plan::Down {
            dir,
            to: local.into(),
            names,
        }
    } else {
        Plan::Up {
            from: local.into(),
            dir,
            names,
        }
    }
}

fn announced(events: &Arc<Mutex<Vec<OpsEvent>>>) -> usize {
    received(events)
        .iter()
        .filter(|event| matches!(event, OpsEvent::Added { .. }))
        .count()
}

#[test]
fn a_move_is_refused_with_a_fixed_text_by_a_server_that_takes_copies_only() {
    let (ops, target, events) = running();
    let local = target.path().to_string_lossy().into_owned();
    let copy_only: Arc<dyn RemoteFs> = Arc::new(Gate {
        moves: false,
        says: MOVE_NEEDS_EXACT,
    });

    for down in [true, false] {
        let error = ops
            .queue(OpKind::Move, plan(down, &local), Arc::clone(&copy_only), false)
            .expect_err("refused");

        assert_eq!(error.code(), IpcErrorCode::CopyOnly, "down: {down}");
        assert_eq!(
            serde_json::to_value(&error).expect("serializable")["message"],
            MOVE_NEEDS_EXACT
        );
    }
    assert_eq!(announced(&events), 0, "nothing was queued");

    for down in [true, false] {
        ops.queue(OpKind::Copy, plan(down, &local), Arc::clone(&copy_only), false)
            .expect("a copy is taken");
    }
    assert_eq!(announced(&events), 2);
}

#[test]
fn a_move_is_refused_with_the_words_the_server_gives_for_it() {
    let (ops, target, events) = running();
    let local = target.path().to_string_lossy().into_owned();
    let unencrypted: Arc<dyn RemoteFs> = Arc::new(Gate {
        moves: false,
        says: MOVE_NEEDS_SECURE,
    });

    for down in [true, false] {
        let error = ops
            .queue(OpKind::Move, plan(down, &local), Arc::clone(&unencrypted), false)
            .expect_err("refused");

        assert_eq!(error.code(), IpcErrorCode::CopyOnly, "down: {down}");
        assert_eq!(
            serde_json::to_value(&error).expect("serializable")["message"],
            MOVE_NEEDS_SECURE
        );
    }
    assert_eq!(announced(&events), 0, "nothing was queued");
}

#[test]
fn a_move_is_queued_for_a_server_that_takes_moves() {
    let (ops, target, events) = running();
    let local = target.path().to_string_lossy().into_owned();
    let exact: Arc<dyn RemoteFs> = Arc::new(Gate {
        moves: true,
        says: MOVE_NEEDS_EXACT,
    });

    for down in [true, false] {
        ops.queue(OpKind::Move, plan(down, &local), Arc::clone(&exact), false)
            .expect("a move is taken");
    }
    assert_eq!(announced(&events), 2);
}
