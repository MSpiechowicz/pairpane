//! (Unix only: they use symbolic links.)
//!
//! A move through a link a server cannot see through, a cancel right after a removal that went elsewhere, and a server
//! that answers fewer looks than it was asked.

use std::fs;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use pretty_assertions::assert_eq;

use crate::model::{ControlAction, OpKind, Outcome, SiteId};
use crate::vfs::{RemoteEntry, RemoteFs, RemoteMeta, RemotePath, RemoteReader, RemoteWriter};

use super::super::Request;
use super::super::testing::{Ended, Rig, long_ago, read, set_times, temp, tree};
use super::down_chain_tests::{cancelled_at, gate};
use super::down_swap_tests::{swap_for_victim, with_victim};
use super::testing::{FOLDER_CHANGED, Fake, REMOVED_ELSEWHERE, download, failure, said};

const UNCHECKED: &str = "It was removed, but the folder it was in could not be checked afterwards: the job was cancelled and the server did not answer in time";

const NOT_SAID: &str =
    "this server does not say where a linked folder really is, so its items cannot be moved through a link";

/// A server with `s.txt` in `x/real/` and in `victim/`, alike; `x/real` is what the swap of a test takes the place of.
fn with_target() -> Arc<Fake> {
    let server = Fake::new();

    server.put("x/real/s.txt", b"s");
    server.put("victim/s.txt", b"V");
    for path in ["x/real/s.txt", "victim/s.txt"] {
        set_times(&server.at(path), long_ago());
    }

    server
}

/// The first read of a file moves `x/real` aside (as `x/real.real`) and puts a link to `victim` in its place.
fn swap_target(server: &Fake) {
    let swap = swap_for_victim(server, "x/real");

    server.switch(|switches| switches.at_first_read = Some(swap));
}

#[test]
fn a_move_through_a_link_is_refused_by_a_server_that_does_not_resolve_links_so_the_target_of_the_link_cannot_be_swapped()
 {
    for relative in [false, true] {
        let server = with_target();

        if relative {
            fs::create_dir(server.at("p")).expect("folder");
            std::os::unix::fs::symlink("../x/real", server.at("p/chosen")).expect("link");
        } else {
            std::os::unix::fs::symlink(server.at("x/real"), server.at("chosen")).expect("link");
        }
        server.switch(|switches| switches.lexical_realpath = true);
        swap_target(&server);
        let dir = if relative { "/p/chosen" } else { "/chosen" };
        let local = temp();

        let ended = Rig::new().run(download(OpKind::Move, &server, dir, &["s.txt"], local.path()));

        assert_eq!(failure(&ended), NOT_SAID, "relative: {relative}");
        assert_eq!(read(&server.at("victim/s.txt")), b"V", "relative: {relative}");
        assert_eq!(read(&server.at("x/real/s.txt")), b"s", "relative: {relative}");
        assert_eq!(tree(local.path()), Vec::<String>::new(), "relative: {relative}");
    }
}

#[test]
fn a_copy_through_a_link_is_not_refused_by_a_server_that_does_not_resolve_links() {
    let server = with_target();

    std::os::unix::fs::symlink(server.at("x/real"), server.at("chosen")).expect("link");
    server.switch(|switches| switches.lexical_realpath = true);
    let local = temp();

    let ended = Rig::new().run(download(OpKind::Copy, &server, "/chosen", &["s.txt"], local.path()));

    assert_eq!(ended.outcome, Outcome::Done);
    assert_eq!(tree(local.path()), ["s.txt"]);
}

#[test]
fn the_target_of_a_link_the_server_resolves_swapped_for_a_link_during_the_job_keeps_the_originals() {
    let server = with_target();
    let local = temp();

    std::os::unix::fs::symlink(server.at("x/real"), server.at("chosen")).expect("link");
    swap_target(&server);

    let moved = Rig::new().run(download(OpKind::Move, &server, "/chosen", &["s.txt"], local.path()));

    assert_eq!(read(&server.at("victim/s.txt")), b"V");
    assert_eq!(read(&server.at("x/real.real/s.txt")), b"s");
    assert_eq!(said(&moved), [FOLDER_CHANGED]);
}

#[test]
fn a_cancel_right_after_a_removal_that_went_to_another_folder_still_reports_it() {
    let server = with_victim();
    let (hook, stopped, go) = gate();

    // The folder is as it was when it is checked, and is a link by the time the server removes the file.
    server.switch(|switches| {
        switches.lexical_realpath = true;
        switches.after_realpath = Some(("/sub".to_owned(), swap_for_victim(&server, "sub")));
        switches.after_remove = Some(hook);
    });

    let (ended, _local) = cancelled_at(&server, "sub", &stopped, &go);

    assert_eq!(ended.outcome, Outcome::Cancelled);
    assert_eq!(said(&ended), [REMOVED_ELSEWHERE]);
}

/// What a server answers to a batch of looks.
type Looks = Box<dyn Fn(&Fake, &[RemotePath], &AtomicBool) -> Vec<io::Result<Option<RemoteMeta>>> + Send + Sync>;

/// What runs with the path of a look at one item.
pub(super) type Watch = Arc<dyn Fn(&RemotePath) + Send + Sync>;

/// A server whose batches of looks are answered by `looks`; all else is the answer of `inner`.
pub(super) struct Meddled {
    inner: Arc<Fake>,
    looks: Looks,
    /// Run right before the server is asked to remove a file.
    before_removal: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Run with the path of each look at one item by its own name (not a batch), right before the server answers it.
    before_lstat: Option<Watch>,
}

impl Meddled {
    /// Answers the first `honest` batches of looks as it should, and every one after with no answer at all.
    fn short(inner: &Arc<Fake>, honest: usize) -> Arc<Self> {
        let honest = AtomicUsize::new(honest);

        Self::new(inner, move |fake, paths, cancel| {
            let honest = honest
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |left| left.checked_sub(1))
                .is_ok();

            if honest {
                fake.lstat_many(paths, cancel)
            } else {
                Vec::new()
            }
        })
    }

    pub(super) fn new(
        inner: &Arc<Fake>,
        looks: impl Fn(&Fake, &[RemotePath], &AtomicBool) -> Vec<io::Result<Option<RemoteMeta>>> + Send + Sync + 'static,
    ) -> Arc<Self> {
        Self::acting(inner, looks, None)
    }

    /// [`Meddled::new`] that also runs `before_removal` right before each removal of a file.
    pub(super) fn acting(
        inner: &Arc<Fake>,
        looks: impl Fn(&Fake, &[RemotePath], &AtomicBool) -> Vec<io::Result<Option<RemoteMeta>>> + Send + Sync + 'static,
        before_removal: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            inner: Arc::clone(inner),
            looks: Box::new(looks),
            before_removal,
            before_lstat: None,
        })
    }

    /// A server that is `inner` in all but this: `before` runs with the path of each look at one item by its own name.
    pub(super) fn watching(inner: &Arc<Fake>, before: Watch) -> Arc<Self> {
        Arc::new(Self {
            inner: Arc::clone(inner),
            looks: Box::new(|fake, paths, cancel| fake.lstat_many(paths, cancel)),
            before_removal: None,
            before_lstat: Some(before),
        })
    }
}

impl RemoteFs for Meddled {
    fn site(&self) -> SiteId {
        self.inner.site()
    }

    fn label(&self) -> &str {
        "short"
    }

    fn read_dir(&self, dir: &RemotePath, cancel: &AtomicBool) -> io::Result<Vec<RemoteEntry>> {
        self.inner.read_dir(dir, cancel)
    }

    fn stat(&self, path: &RemotePath) -> io::Result<Option<RemoteMeta>> {
        self.inner.stat(path)
    }

    fn read_link(&self, path: &RemotePath) -> io::Result<String> {
        self.inner.read_link(path)
    }

    fn lstat(&self, path: &RemotePath) -> io::Result<Option<RemoteMeta>> {
        if let Some(before) = &self.before_lstat {
            before(path);
        }

        self.inner.lstat(path)
    }

    fn lstat_many(&self, paths: &[RemotePath], cancel: &AtomicBool) -> Vec<io::Result<Option<RemoteMeta>>> {
        (self.looks)(&self.inner, paths, cancel)
    }

    fn realpath(&self, path: &RemotePath) -> io::Result<RemotePath> {
        self.inner.realpath(path)
    }

    fn open_read(&self, path: &RemotePath) -> io::Result<Box<dyn RemoteReader>> {
        self.inner.open_read(path)
    }

    fn remove_file(&self, path: &RemotePath) -> io::Result<()> {
        if let Some(act) = &self.before_removal {
            act();
        }

        self.inner.remove_file(path)
    }

    fn remove_dir(&self, path: &RemotePath) -> io::Result<()> {
        self.inner.remove_dir(path)
    }

    fn rename(&self, from: &RemotePath, to: &RemotePath) -> io::Result<()> {
        self.inner.rename(from, to)
    }

    fn make_dir(&self, path: &RemotePath, mode: u32) -> io::Result<()> {
        self.inner.make_dir(path, mode)
    }

    fn create_new(&self, path: &RemotePath, mode: u32) -> io::Result<Box<dyn RemoteWriter>> {
        self.inner.create_new(path, mode)
    }

    fn set_folder_meta(&self, path: &RemotePath, mode: u32, modified_s: Option<u32>) -> io::Result<()> {
        self.inner.set_folder_meta(path, mode, modified_s)
    }
}

/// Moves `s.txt` from `sub` of a server that answers `honest` batches of looks right, and then none, and has `sub` swapped for a link
/// to `victim` by the first read of a file.
fn move_from_short(honest: usize) -> (Arc<Fake>, Ended) {
    let server = with_victim();

    server.switch(|switches| {
        switches.lexical_realpath = true;
        switches.at_first_read = Some(swap_for_victim(&server, "sub"));
    });
    let local = temp();
    let short = Meddled::short(&server, honest);
    let request = Request::download(
        OpKind::Move,
        short,
        RemotePath::new("/sub").expect("path"),
        vec!["s.txt".to_owned()],
        local.path().to_owned(),
        false,
    );

    (server, Rig::new().run(request))
}

#[test]
fn a_server_that_answers_fewer_looks_than_asked_when_the_move_starts_refuses_it() {
    let (server, ended) = move_from_short(0);

    assert_eq!(
        failure(&ended),
        "the server answered a different number of looks than were asked"
    );
    assert_eq!(read(&server.at("sub/s.txt")), b"s");
    assert_eq!(read(&server.at("victim/s.txt")), b"V");
}

#[test]
fn a_server_that_answers_fewer_looks_than_asked_before_a_removal_has_it_kept() {
    let (server, ended) = move_from_short(1);

    assert_eq!(ended.outcome, Outcome::Done);
    assert!(
        said(&ended)[0].ends_with("the server answered a different number of looks than were asked"),
        "{:?}",
        said(&ended)
    );
    assert_eq!(read(&server.at("victim/s.txt")), b"V", "what the link leads to stays");
    assert_eq!(read(&server.at("sub.real/s.txt")), b"s", "so does the original");
}

/// A server whose batches of looks, from the moment `removed` is raised, wait for the flag they are given (as a real one waits
/// for its reply), up to 4 s.
pub(super) fn stalling_after_removal(server: &Arc<Fake>, removed: &Arc<AtomicBool>) -> Arc<Meddled> {
    let removed = Arc::clone(removed);

    Meddled::new(server, move |fake, paths, cancel| {
        let from = Instant::now();

        while removed.load(Ordering::SeqCst)
            && !cancel.load(Ordering::Acquire)
            && from.elapsed() < Duration::from_secs(4)
        {
            thread::sleep(Duration::from_millis(10));
        }

        fake.lstat_many(paths, cancel)
    })
}

/// Runs `request`, which removes one file from `server`, and cancels the job right after the server removed it (when
/// `removed` is raised), with the check after the removal given `grace` once cancelled. Returns how the job ended and how
/// long it took from the cancel.
fn cancelled_after_removal(
    server: &Arc<Fake>,
    request: Request,
    removed: Arc<AtomicBool>,
    grace: Duration,
) -> (Ended, Duration) {
    let mut rig = Rig::hooked(|hooks| hooks.check_grace = Some(grace));
    let (held, stopped, go) = gate();
    let hook = Arc::new(move || {
        removed.store(true, Ordering::SeqCst);
        held();
    });

    server.switch(|switches| switches.after_remove = Some(hook));
    let job = rig.start(request);
    stopped.recv_timeout(Duration::from_secs(10)).expect("the removal");
    let cancelled = Instant::now();
    rig.engine.control(job, ControlAction::Cancel).expect("known job");
    go.send(()).expect("the server waits");

    let ended = rig.wait_ended(job);

    (ended, cancelled.elapsed())
}

/// Cancels `request`, a removal of `a.txt` from `server` through a server that stalls the looks after it (see
/// [`stalling_after_removal`]), and asserts that the job is given up at the grace, reporting the removal as unchecked.
pub(super) fn is_given_up_at_the_grace(server: &Arc<Fake>, request: Request, removed: Arc<AtomicBool>) {
    let (ended, took) = cancelled_after_removal(server, request, removed, Duration::from_millis(300));

    assert_eq!(ended.outcome, Outcome::Cancelled);
    assert_eq!(said(&ended), [UNCHECKED]);
    assert!(took < Duration::from_secs(2), "the cancel took {took:?}");
}

#[test]
fn a_server_that_stalls_the_check_after_a_removal_does_not_hold_a_cancelled_job_beyond_the_grace() {
    let server = Fake::new();
    let removed = Arc::new(AtomicBool::new(false));
    let local = temp();
    let request = Request::download(
        OpKind::Move,
        stalling_after_removal(&server, &removed),
        RemotePath::root(),
        vec!["a.txt".to_owned()],
        local.path().to_owned(),
        false,
    );

    server.put("a.txt", b"a");

    is_given_up_at_the_grace(&server, request, removed);
}

#[test]
fn an_empty_folder_the_server_removed_is_kept_here_when_the_move_is_cancelled_during_the_check_after() {
    use std::sync::Mutex;
    use std::sync::mpsc;

    let server = Fake::new();
    server.put("d/a.txt", b"a");
    fs::create_dir(server.at("d/e")).expect("an empty folder");

    let (reached, at_check) = mpsc::channel::<()>();
    let (go, go_on) = mpsc::channel::<()>();
    let go_on = Mutex::new(go_on);
    let fired = AtomicBool::new(false);
    let gone = server.at("d/e");
    let meddled = Meddled::new(&server, move |fake, paths, cancel| {
        // The check after the removal of `d/e`: held until the job is cancelled, then answered short.
        if !gone.exists() && !fired.swap(true, Ordering::SeqCst) {
            reached.send(()).expect("told");
            go_on
                .lock()
                .expect("lock")
                .recv_timeout(Duration::from_secs(10))
                .expect("let go");
            return Vec::new();
        }
        fake.lstat_many(paths, cancel)
    });
    let local = temp();
    let mut rig = Rig::new();
    let request = Request::download(
        OpKind::Move,
        meddled,
        RemotePath::root(),
        vec!["d".to_owned()],
        local.path().to_owned(),
        false,
    );
    let job = rig.start(request);

    at_check
        .recv_timeout(Duration::from_secs(10))
        .expect("the check after the removal of d/e");
    rig.engine.control(job, ControlAction::Cancel).expect("a known job");
    go.send(()).expect("let go");
    let ended = rig.wait_ended(job);

    assert_eq!(ended.outcome, Outcome::Cancelled);
    assert!(!server.at("d/e").exists(), "removed from the server");
    assert!(local.path().join("d/e").is_dir(), "{:?}", tree(local.path()));
    assert_eq!(said(&ended).len(), 1, "{:?}", said(&ended));
}
