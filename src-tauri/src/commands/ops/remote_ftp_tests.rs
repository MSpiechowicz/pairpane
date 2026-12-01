//! Tests of `ops_remote` against an FTP or FTPS server in this process: an upload over FTPS lands on the server byte for
//! byte, and a move to or from a server that does not list `MLST`, or is reached over plain FTP, is refused before anything
//! is queued or changed (FTPS with `MLST` moves).

use pairpane_core::model::{IpcErrorCode, OpKind, Outcome, RemoteProtocol, SiteId};
use pairpane_core::ops::{MOVE_NEEDS_EXACT, MOVE_NEEDS_SECURE};
use pairpane_remote::test_server::ftp::{CertKind, FtpSettings, Tls};

use super::remote_tests::{folder, send, server};
use super::tests::{received, running, wait_for_end};
use super::*;
use crate::commands::remote::ftp_tests::{FtpFixture, PASSWORD};
use crate::commands::testing::folder_with;

/// A server that does not list `MLST` has no exact time to compare a moved file by.
const NO_MLST: &[&str] = &["MLST"];

/// Bytes that no two neighbouring blocks share, more than a few blocks of a transfer.
fn patterned(len: usize) -> Vec<u8> {
    (0..len)
        .map(|at| u8::try_from((at * 7 + at / 251) % 256).expect("a byte"))
        .collect()
}

/// The file at `path` holds `bytes`.
fn holds(path: impl AsRef<std::path::Path>, bytes: impl AsRef<[u8]>) {
    assert_eq!(std::fs::read(path).expect("file"), bytes.as_ref());
}

/// The announcements of jobs so far.
fn announced(events: &Arc<Mutex<Vec<OpsEvent>>>) -> usize {
    received(events)
        .iter()
        .filter(|event| matches!(event, OpsEvent::Added { .. }))
        .count()
}

/// A plain FTP server with the files `data/a.txt` and a folder `up`, a connected site of it, and `hidden` features it does
/// not list.
fn plain(hidden: &[&str]) -> (FtpFixture, SiteId) {
    let fixture = FtpFixture::new(RemoteProtocol::Ftp, Tls::Off, CertKind::Trusted);

    fixture.hide(hidden);
    fixture.server.put("data/a.txt", b"on the server");
    std::fs::create_dir(fixture.server.root().join("up")).expect("the folder");

    let site = fixture.site();

    (fixture, site)
}

/// The same over FTPS, whose certificate is trusted: moves are only taken over it.
fn secure() -> (FtpFixture, SiteId) {
    let fixture = FtpFixture::with(
        RemoteProtocol::Ftps,
        FtpSettings {
            tls: Tls::Required,
            password: Some(PASSWORD.to_owned()),
            cert: CertKind::Trusted,
            chmod: true,
        },
    );

    fixture.trust_root();
    fixture.server.put("data/a.txt", b"on the server");
    std::fs::create_dir(fixture.server.root().join("up")).expect("the folder");

    let site = fixture.site();

    (fixture, site)
}

/// `ops_remote` of `a.txt` of the folder `data` of the server, to the local folder `to`.
fn send_down(ops: &Ops, fixture: &FtpFixture, (kind, site): (OpKind, SiteId), to: &str) -> CommandResult<JobId> {
    send(
        ops,
        &fixture.remotes,
        kind,
        server(site, "/data"),
        folder(to),
        &["a.txt"],
    )
}

/// `ops_remote` of `up.txt` of the local folder `from`, to the folder `up` of the server.
fn send_up(ops: &Ops, fixture: &FtpFixture, (kind, site): (OpKind, SiteId), from: &str) -> CommandResult<JobId> {
    send(
        ops,
        &fixture.remotes,
        kind,
        folder(from),
        server(site, "/up"),
        &["up.txt"],
    )
}

#[test]
fn an_upload_over_ftps_lands_on_the_server_byte_for_byte() {
    let fixture = FtpFixture::with(
        RemoteProtocol::Ftps,
        FtpSettings {
            tls: Tls::Required,
            password: Some(PASSWORD.to_owned()),
            cert: CertKind::Trusted,
            chmod: true,
        },
    );
    fixture.trust_root();
    std::fs::create_dir(fixture.server.root().join("up")).expect("the folder");
    let site = fixture.site();

    let big = patterned(300_000);
    let (_source, from) = folder_with(&[("big.bin", &big), ("empty.txt", b""), ("small.txt", b"twelve bytes")]);
    let (ops, _target, events) = running();

    let id = send(
        &ops,
        &fixture.remotes,
        OpKind::Copy,
        folder(&from),
        server(site, "/up"),
        &["big.bin", "empty.txt", "small.txt"],
    )
    .expect("queued");

    assert_eq!(wait_for_end(&events), Outcome::Done);
    assert_eq!(announced(&events), 1, "job {id:?}");

    let on_server = fixture.server.root().join("up");

    holds(on_server.join("big.bin"), &big);
    holds(on_server.join("empty.txt"), b"");
    holds(on_server.join("small.txt"), b"twelve bytes");
    assert_eq!(
        std::fs::read_dir(&on_server).expect("folder").count(),
        3,
        "no temporary file is left"
    );
    // The originals of a copy stay.
    holds(std::path::Path::new(&from).join("big.bin"), &big);
}

/// A move either way is refused with `text` and the code `copyOnly` by the server `site` of `fixture`, before anything is queued or
/// changed; a copy is taken, and removes nothing.
fn assert_copy_only(fixture: &FtpFixture, site: SiteId, text: &str) {
    let (ops, target, events) = running();
    let (_source, from) = folder_with(&[("up.txt", b"on this computer")]);
    let to = target.path().to_string_lossy().into_owned();

    let down = send_down(&ops, fixture, (OpKind::Move, site), &to).expect_err("refused");
    let up = send_up(&ops, fixture, (OpKind::Move, site), &from).expect_err("refused");

    for error in [&down, &up] {
        assert_eq!(error.code(), IpcErrorCode::CopyOnly);
        assert_eq!(serde_json::to_value(error).expect("serializable")["message"], text);
    }
    assert_eq!(announced(&events), 0, "nothing was queued");
    holds(fixture.server.root().join("data/a.txt"), b"on the server");
    assert_eq!(
        std::fs::read_dir(fixture.server.root().join("up"))
            .expect("folder")
            .count(),
        0
    );
    assert_eq!(std::fs::read_dir(target.path()).expect("folder").count(), 0);
    assert!(std::path::Path::new(&from).join("up.txt").exists());

    // A copy is taken: it removes nothing.
    send_down(&ops, fixture, (OpKind::Copy, site), &to).expect("queued");

    assert_eq!(wait_for_end(&events), Outcome::Done);
    holds(target.path().join("a.txt"), b"on the server");
    assert!(fixture.server.root().join("data/a.txt").exists());
}

#[test]
fn a_move_is_refused_with_a_fixed_text_by_a_server_that_does_not_list_mlst_and_nothing_is_changed() {
    let (fixture, site) = plain(NO_MLST);

    assert_copy_only(&fixture, site, MOVE_NEEDS_EXACT);
}

#[test]
fn a_move_over_plain_ftp_is_refused_even_by_a_server_that_lists_mlst_and_nothing_is_changed() {
    let (fixture, site) = plain(&[]);

    assert_copy_only(&fixture, site, MOVE_NEEDS_SECURE);
}

#[test]
fn a_move_to_or_from_an_ftps_server_that_lists_mlst_is_queued_and_moves_the_files() {
    let (fixture, site) = secure();
    let (ops, target, events) = running();
    let (_source, from) = folder_with(&[("up.txt", b"on this computer")]);
    let to = target.path().to_string_lossy().into_owned();

    send_down(&ops, &fixture, (OpKind::Move, site), &to).expect("queued");

    assert_eq!(wait_for_end(&events), Outcome::Done);
    holds(target.path().join("a.txt"), b"on the server");
    assert!(!fixture.server.root().join("data/a.txt").exists());

    let (ops, _target, events) = running();

    send_up(&ops, &fixture, (OpKind::Move, site), &from).expect("queued");

    assert_eq!(wait_for_end(&events), Outcome::Done);
    holds(fixture.server.root().join("up/up.txt"), b"on this computer");
    assert!(!std::path::Path::new(&from).join("up.txt").exists());
}
