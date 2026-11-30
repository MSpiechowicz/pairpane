//! Tests of `remote_view_open`: a file of a server in this process opened as a session under the server's name and time,
//! what is refused before a thread or the server is asked, what is refused of what is on the server, a copy that is never
//! left on the disk, and the texts the page is told (never a host or a path).

use std::io;
use std::sync::atomic::AtomicBool;

use pairpane_core::archive::MAX_VIEW_ENTRY;
use pairpane_core::listing::platform;
use pairpane_core::model::{IpcErrorCode, SiteId, ViewKind};
use pairpane_core::ops::MAX_NAME_UNITS;
use pairpane_core::vfs::{RemoteEntry, RemoteFs, RemoteKind, RemoteMeta, RemotePath, RemoteReader};
use tauri::async_runtime::block_on;

use super::private_temp_tests::folders_holding;
use super::remote_file::{local_name, open_capped, server_file_error};
use super::*;
use crate::commands::remote::fixtures::{BAD_FOLDERS, Fixture, SEEN, bad_names, said, served, without_pool};

fn open_file(viewer: &Viewer, fixture: &Fixture, site: SiteId, dir: &str, name: &str) -> CommandResult<ViewOpened> {
    block_on(viewer.open_server_file(&fixture.remotes, site, dir.to_owned(), name.to_owned()))
}

/// A server that holds one file of the size `declared` and stops the read of it after `until` bytes: with an error when
/// `lost`, as the end of the file otherwise.
struct Breaking {
    declared: u64,
    until: usize,
    lost: bool,
}

struct BreakingReader {
    meta: RemoteMeta,
    sent: usize,
    until: usize,
    lost: bool,
}

impl RemoteReader for BreakingReader {
    fn read(&mut self, buf: &mut [u8], _cancel: &AtomicBool) -> io::Result<usize> {
        if self.sent >= self.until && !self.lost {
            return Ok(0);
        }
        if self.sent >= self.until {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "The connection to the server was lost",
            ));
        }

        let count = buf.len().min(self.until - self.sent);
        buf[..count].fill(b'x');
        self.sent += count;

        Ok(count)
    }

    fn meta(&mut self) -> io::Result<RemoteMeta> {
        Ok(self.meta)
    }
}

impl Breaking {
    fn meta(&self) -> RemoteMeta {
        RemoteMeta {
            kind: RemoteKind::File,
            size: self.declared,
            modified_ms: Some(SEEN),
            mode: Some(0o644),
        }
    }
}

impl RemoteFs for Breaking {
    fn site(&self) -> SiteId {
        SiteId(1)
    }

    fn label(&self) -> &str {
        "me@box"
    }

    fn read_dir(&self, _dir: &RemotePath, _cancel: &AtomicBool) -> io::Result<Vec<RemoteEntry>> {
        Ok(Vec::new())
    }

    fn stat(&self, _path: &RemotePath) -> io::Result<Option<RemoteMeta>> {
        Ok(Some(self.meta()))
    }

    fn read_link(&self, _path: &RemotePath) -> io::Result<String> {
        Err(io::ErrorKind::Unsupported.into())
    }

    fn lstat(&self, _path: &RemotePath) -> io::Result<Option<RemoteMeta>> {
        Ok(Some(self.meta()))
    }

    fn open_read(&self, _path: &RemotePath) -> io::Result<Box<dyn RemoteReader>> {
        Ok(Box::new(BreakingReader {
            meta: self.meta(),
            sent: 0,
            until: self.until,
            lost: self.lost,
        }))
    }
}

#[test]
fn a_server_file_opens_as_a_session_under_the_servers_name_and_time_and_leaves_no_copy() {
    let (fixture, site) = served("pairpane-view-test-remote-one.txt", b"hello from the server\n");
    let viewer = Viewer::default();

    let opened = open_file(&viewer, &fixture, site, "/data", "pairpane-view-test-remote-one.txt").expect("opened");

    assert_eq!(opened.name, "pairpane-view-test-remote-one.txt");
    assert_eq!(opened.size, 22);
    assert_eq!(opened.modified, Some(SEEN));
    assert_eq!(opened.kind, ViewKind::Text);
    assert_eq!(
        block_on(viewer.bytes(opened.session, 0, 64)).expect("read"),
        b"hello from the server\n"
    );
    // On Windows a file that is open cannot be deleted: the sweep removes it later.
    #[cfg(unix)]
    assert!(folders_holding("pairpane-view-test-remote-one.txt").is_empty());
}

#[cfg(unix)]
#[test]
fn a_name_too_long_for_the_copy_is_shown_whole_and_kept_as_a_kind_by_its_extension() {
    let long = format!("{}.md", "n".repeat(200));
    let (fixture, site) = served(&long, b"# heading\n");

    let opened = open_file(&Viewer::default(), &fixture, site, "/data", &long).expect("opened");

    assert_eq!(opened.name, long);
    assert_eq!(opened.kind, ViewKind::Markdown);
    assert!(folders_holding(&local_name(&long)).is_empty());
}

#[test]
fn what_is_not_a_regular_file_is_refused_with_nothing_copied_and_nothing_said_of_the_server() {
    let fixture = Fixture::new();
    fixture.server.put("data/folder/inside.txt", b"x");
    fixture
        .server
        .put("data/pairpane-view-test-remote-target.txt", b"target");
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        "pairpane-view-test-remote-target.txt",
        fixture
            .server
            .root
            .path()
            .join("data/pairpane-view-test-remote-link.txt"),
    )
    .expect("link");
    let site = fixture.site();
    let viewer = Viewer::default();

    let mut cases = vec![
        (
            "folder",
            IpcErrorCode::InvalidInput,
            "this is a folder on the server: only regular files are opened",
        ),
        (
            "missing.txt",
            IpcErrorCode::NotFound,
            "This file or its folder no longer exists on the server.",
        ),
    ];
    #[cfg(unix)]
    cases.push((
        "pairpane-view-test-remote-link.txt",
        IpcErrorCode::InvalidInput,
        "this is a link on the server: only regular files are opened",
    ));
    for (name, code, text) in cases {
        let error = open_file(&viewer, &fixture, site, "/data", name).expect_err(name);

        assert_eq!(error.code(), code, "{name}");
        assert!(said(&error, &fixture).contains(text), "{name}");
    }
    assert!(folders_holding("pairpane-view-test-remote-link.txt").is_empty());
    assert!(folders_holding("pairpane-view-test-remote-target.txt").is_empty());
    let gone = open_file(&viewer, &fixture, site, "/nowhere", "a.txt").expect_err("no folder");
    assert_eq!(gone.code(), IpcErrorCode::NotFound);
}

#[test]
fn a_file_over_the_cap_is_too_big_and_neither_a_copy_nor_a_read_of_it_is_made() {
    let (fixture, site) = served("pairpane-view-test-remote-big.bin", &[7_u8; 11]);
    let fs = block_on(fixture.remotes.fs_of(site)).expect("the site");
    let dir = RemotePath::new("/data").expect("a folder");
    let reads = || fixture.server.counts.reads.load(std::sync::atomic::Ordering::Relaxed);
    let before = reads();

    let error = open_capped(fs.as_ref(), &dir, "pairpane-view-test-remote-big.bin", 10).expect_err("too big");

    let shown = server_file_error(&error);
    assert_eq!(shown.code(), IpcErrorCode::InvalidInput);
    assert!(said(&shown, &fixture).contains("too big to view from the server"));
    assert_eq!(reads(), before, "not a byte was asked for");
    assert!(folders_holding("pairpane-view-test-remote-big.bin").is_empty());

    let at_the_cap = open_capped(fs.as_ref(), &dir, "pairpane-view-test-remote-big.bin", 11).expect("fits");
    assert_eq!(at_the_cap.size, 11);
}

#[test]
fn a_read_that_fails_half_way_shows_nothing_and_leaves_no_copy() {
    let fs = Breaking {
        declared: 100_000,
        until: 70_000,
        lost: true,
    };
    let dir = RemotePath::new("/data").expect("a folder");

    let error = open_capped(&fs, &dir, "pairpane-view-test-remote-broken.txt", MAX_VIEW_ENTRY).expect_err("lost");

    assert_eq!(error.kind(), io::ErrorKind::ConnectionAborted);
    let shown = server_file_error(&error);
    assert_eq!(shown.code(), IpcErrorCode::Io);
    assert!(format!("{shown:?}").contains("The connection to the server was lost"));
    assert!(folders_holding("pairpane-view-test-remote-broken.txt").is_empty());
}

#[test]
fn a_file_that_ends_before_the_size_the_server_said_is_not_shown() {
    let fs = Breaking {
        declared: 100,
        until: 40,
        lost: false,
    };
    let dir = RemotePath::new("/data").expect("a folder");

    let error = open_capped(&fs, &dir, "pairpane-view-test-remote-short.txt", MAX_VIEW_ENTRY).expect_err("changed");

    let shown = server_file_error(&error);
    assert_eq!(shown.code(), IpcErrorCode::Io);
    assert!(format!("{shown:?}").contains("the file on the server changed while it was read"));
    assert!(folders_holding("pairpane-view-test-remote-short.txt").is_empty());
}

#[test]
fn a_bad_folder_a_bad_name_or_a_site_that_is_not_connected_is_refused_before_a_thread_or_the_server() {
    let fixture = Fixture::new();
    // A site that is not connected and every place taken: a request that fails its check is told so, not busy and not
    // unreachable.
    let site = SiteId(9);
    let connected = fixture.site();
    let _places = [site, site, connected, connected].map(|site| fixture.remotes.begin_read(site).expect("a place"));
    let viewer = Viewer::default();

    for dir in BAD_FOLDERS {
        let error = open_file(&viewer, &fixture, site, dir, "a.txt").expect_err("refused");

        assert_eq!(error.code(), IpcErrorCode::InvalidInput, "{dir:?}");
    }
    // `LONGNA~1.TXT` is a name like any other to view (it is the item that is listed), and a name too long is the server's
    // to refuse: of the names that are not names, the rest are refused here.
    let viewable = |name: &String| name != "LONGNA~1.TXT" && name.len() <= MAX_NAME_UNITS;
    for name in bad_names().into_iter().filter(viewable) {
        let error = open_file(&viewer, &fixture, site, "/data", &name).expect_err("refused");

        assert_eq!(error.code(), IpcErrorCode::InvalidInput, "{name:?}");
        said(&error, &fixture);
    }

    let busy = open_file(&viewer, &fixture, connected, "/data", "a.txt").expect_err("busy");
    assert_eq!(busy.code(), IpcErrorCode::Busy);
}

#[test]
fn a_site_that_is_gone_or_a_pool_that_is_not_there_is_a_fixed_error() {
    let (fixture, site) = served("a.txt", b"x");
    let viewer = Viewer::default();
    block_on(fixture.remotes.disconnect(site)).expect("closed");

    for site in [SiteId(9), site] {
        let error = open_file(&viewer, &fixture, site, "/data", "a.txt").expect_err("refused");

        assert_eq!(error.code(), IpcErrorCode::Io);
        assert!(said(&error, &fixture).contains("Cannot reach this server"));
    }

    let none = without_pool();
    let error = block_on(viewer.open_server_file(&none, SiteId(9), "/data".to_owned(), "a.txt".to_owned()))
        .expect_err("no pool");
    assert_eq!(error.code(), IpcErrorCode::Unsupported);
}

#[test]
fn a_third_open_is_busy_while_two_are_outstanding_and_a_freed_place_is_taken() {
    let (fixture, site) = served("pairpane-view-test-remote-busy.txt", b"x");
    let first = fixture.remotes.begin_read(site).expect("first place");
    let _second = fixture.remotes.begin_read(site).expect("second place");
    let viewer = Viewer::default();

    let busy = open_file(&viewer, &fixture, site, "/data", "pairpane-view-test-remote-busy.txt").expect_err("busy");
    assert_eq!(busy.code(), IpcErrorCode::Busy);

    drop(first);
    open_file(&viewer, &fixture, site, "/data", "pairpane-view-test-remote-busy.txt").expect("a freed place");
}

#[test]
fn the_copy_is_named_for_this_computers_disk_whatever_the_server_calls_the_file() {
    let long = format!("{}.txt", "é".repeat(300));
    let cases = [
        ("notes.txt", "notes.txt"),
        ("archive.tar.gz", "archive.tar.gz"),
        ("a\\b:c*d?e\"f<g>h|i.txt", "a_b_c_d_e_f_g_h_i.txt"),
        (".bashrc", "file.bashrc"),
        ("noextension", "noextension"),
        ("trailing. . ", "trailing"),
        ("...", "file"),
        ("x.not an extension", "x.not an extension"),
        ("CON.txt", "_CON.txt"),
        ("nul", "_nul"),
        ("tab\there.txt", "tab_here.txt"),
    ];

    for (server, local) in cases {
        assert_eq!(local_name(server), local, "{server:?}");
    }

    for server in cases
        .map(|(server, _)| server)
        .into_iter()
        .chain([long.as_str(), "", "🙂.rs"])
    {
        let local = local_name(server);

        assert!(platform::is_plain_name(&local), "{server:?} -> {local:?}");
        assert!(local.len() <= 120, "{server:?} -> {local:?}");
        assert!(!local.contains(['/', '\\', ':', '\0']), "{server:?} -> {local:?}");
    }
    assert_eq!(
        local_name(&long).chars().filter(|c| *c == 'é').count(),
        50,
        "cut at a character"
    );
    assert!(local_name(&long).ends_with(".txt"));
}

#[test]
fn the_page_is_told_a_fixed_text_per_failure_and_never_a_path_or_the_systems_wording() {
    let kind = |kind| server_file_error(&io::Error::new(kind, "/secret/path"));
    let bare = |kind: io::ErrorKind| server_file_error(&io::Error::from(kind));

    let shown = [
        kind(io::ErrorKind::NotFound),
        kind(io::ErrorKind::PermissionDenied),
        bare(io::ErrorKind::Other),
        bare(io::ErrorKind::InvalidInput),
    ];
    for error in &shown {
        assert!(!format!("{error:?}").contains("secret"), "{error:?}");
    }
    assert_eq!(shown[0].code(), IpcErrorCode::NotFound);
    assert_eq!(shown[1].code(), IpcErrorCode::Io);
    assert!(format!("{:?}", shown[1]).contains("does not allow"));
    assert_eq!(shown[2].code(), IpcErrorCode::Io);
    assert!(format!("{:?}", shown[2]).contains("the file cannot be read from the server"));

    // An error with a text of its own (the pool's, the core's) keeps it, with the code its kind says.
    let timed_out = server_file_error(&io::Error::new(io::ErrorKind::TimedOut, "The server did not answer"));
    assert_eq!(timed_out.code(), IpcErrorCode::Timeout);
    assert!(format!("{timed_out:?}").contains("The server did not answer"));
    let unsupported = server_file_error(&io::Error::new(io::ErrorKind::Unsupported, "not on this server"));
    assert_eq!(unsupported.code(), IpcErrorCode::Unsupported);
}
