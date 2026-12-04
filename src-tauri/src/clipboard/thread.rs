//! The thread that owns the system clipboard. It starts with the first use (the app that never sends or receives a
//! clipboard never opens one) and then lives with the app, holding the clipboard it opened: what was put on it is served
//! from there on X11 and Wayland, so it must outlive the window, which only hides in the tray.
//!
//! Everything that touches the clipboard is a job that runs on this thread, one at a time, and its caller waits for the
//! answer for [`WAIT`] at most (a clipboard that another program holds can block), or for [`READ_WAIT`] when it reads
//! (a large picture is decoded by the system's clipboard library on this thread). A caller is therefore a blocking
//! thread, never a task of the async runtime.
//!
//! A job is not stopped by its caller giving up, so two things keep one that is not wanted any more from landing: a job
//! whose caller has stopped waiting, or that is no longer wanted by the caller's own account (a clipboard from a device
//! that was unpaired meanwhile), is not run when its turn comes; and the queue is one job long, so a caller that finds
//! the thread busy with one job and holding another is refused at once ([`Failure::Busy`]) instead of adding to a
//! pile of jobs (which can hold the pixels of a picture of 256 MiB each).
//!
//! The thread can also watch the clipboard for the changes that are sent to the devices it is kept in step with (see
//! `watch.rs`). A watch is not a job: its tick runs on this thread between jobs, never takes the place of the queued one,
//! and the thread waits for jobs only as long as the next tick is away, and for ever while no watch is installed. The tick
//! gets the clipboard as an [`Open`] that opens it only when asked, so a watch that has nothing to do opens none.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use super::backend::{Backend, Failure, System};

/// How long a caller waits for the clipboard thread.
pub const WAIT: Duration = Duration::from_secs(5);

/// How long a caller that reads the clipboard waits: reading a large picture (a screenshot) makes the library decode it,
/// which takes longer than a write or a read of text, and the read is the user's own command, so it may take its time.
pub const READ_WAIT: Duration = Duration::from_secs(20);

/// The jobs waiting for the thread, besides the one it is running.
const QUEUED: usize = 1;

/// Opens the clipboard; called on the clipboard thread, again after a failure.
pub type Factory = Arc<dyn Fn() -> Result<Box<dyn Backend>, Failure> + Send + Sync>;

/// A piece of work for the clipboard thread.
type Job = Box<dyn FnOnce(&mut Slot) + Send>;

/// What the thread is sent: a job, or a nudge to look at what it was waiting on (a watch was installed).
enum Message {
    Job(Job),
    Wake,
}

/// The way to the thread. The one place in the queue is counted here and not by the channel, so a nudge, which is not a job,
/// never takes it from a caller that has one.
struct Lane {
    sender: mpsc::Sender<Message>,
    /// The jobs sent and not yet taken by the thread.
    queued: Arc<AtomicUsize>,
    /// Whether a nudge is on its way to the thread and not yet taken: one is enough, however many are asked for, so a caller
    /// that installs watches in a loop cannot pile messages up while the thread is busy.
    nudged: Arc<AtomicBool>,
}

/// The clipboard of the thread, as a watch is given it: opened when it is first asked for.
pub trait Open {
    fn backend(&mut self) -> Result<&mut dyn Backend, Failure>;
}

/// What a watch wants after its tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Tick again after this long.
    Again(Duration),
    /// The watch is over.
    Stop,
}

/// Something that looks at the clipboard from time to time, on the clipboard thread.
pub trait Watching: Send {
    /// One look. It runs on the clipboard thread and must not wait long: a job is not started while it runs.
    fn tick(&mut self, clipboard: &mut dyn Open) -> Step;
}

/// The one watch of the thread: whether it is installed, and the one that is waiting to be taken up.
#[derive(Default)]
struct Install {
    running: bool,
    /// Asked to be installed while one ran: if that one stops now it is because of what it saw before, so it looks again.
    poked: bool,
    pending: Option<Box<dyn Watching>>,
}

/// The clipboard of the thread, opened when a job first needs it (and again when opening failed).
struct Slot {
    open: Factory,
    backend: Option<Box<dyn Backend>>,
}

impl Open for Slot {
    fn backend(&mut self) -> Result<&mut dyn Backend, Failure> {
        Slot::backend(self)
    }
}

impl Slot {
    fn backend(&mut self) -> Result<&mut (dyn Backend + '_), Failure> {
        if self.backend.is_none() {
            self.backend = Some((self.open)()?);
        }

        match self.backend.as_mut() {
            Some(backend) => Ok(&mut **backend),
            None => Err(Failure::Unavailable),
        }
    }
}

/// The clipboard thread, started by the first job.
pub struct ClipboardThread {
    open: Factory,
    wait: Duration,
    read_wait: Duration,
    lane: Mutex<Option<Lane>>,
    install: Arc<Mutex<Install>>,
    /// How many nudges were sent to the thread.
    #[cfg(test)]
    nudges: AtomicUsize,
}

impl ClipboardThread {
    /// The thread of the system's clipboard.
    pub fn system() -> Self {
        Self::new(Arc::new(System::open))
    }

    /// A thread that opens its clipboard with `open`.
    pub fn new(open: Factory) -> Self {
        Self {
            open,
            wait: WAIT,
            read_wait: READ_WAIT,
            lane: Mutex::new(None),
            install: Arc::default(),
            #[cfg(test)]
            nudges: AtomicUsize::new(0),
        }
    }

    /// How many nudges were sent to the thread (those that were not left out because one was waiting).
    #[cfg(test)]
    pub fn nudges(&self) -> usize {
        self.nudges.load(Ordering::Acquire)
    }

    /// How many jobs wait in the queue for the thread, besides the one it runs.
    #[cfg(test)]
    pub fn queued(&self) -> usize {
        lock(&self.lane)
            .as_ref()
            .map_or(0, |lane| lane.queued.load(Ordering::Acquire))
    }

    /// The same thread, with its callers waiting `wait` for an answer.
    #[cfg(test)]
    pub fn waiting(mut self, wait: Duration) -> Self {
        self.wait = wait;

        self
    }

    /// The same thread, with its callers that read waiting `wait` for an answer.
    #[cfg(test)]
    pub fn reading(mut self, wait: Duration) -> Self {
        self.read_wait = wait;

        self
    }

    /// Runs `work` on the clipboard thread and answers with what it answered, or [`Failure::TimedOut`] when it did not in
    /// time. The work that was started is not stopped by the timeout, but one that has not started is not run. The app
    /// reads with [`ClipboardThread::read`] and writes with [`ClipboardThread::run_with`]; this is the plain form.
    #[cfg(test)]
    pub fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut dyn Backend) -> Result<T, Failure> + Send + 'static,
    ) -> Result<T, Failure> {
        self.run_within(self.wait, || true, work)
    }

    /// Runs work that reads the clipboard like a write is run, but waits for it [`READ_WAIT`].
    pub fn read<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut dyn Backend) -> Result<T, Failure> + Send + 'static,
    ) -> Result<T, Failure> {
        self.run_within(self.read_wait, || true, work)
    }

    /// Runs work that writes `payload` (what is to be written, which can be a picture of 256 MiB; `work` is given it when it
    /// runs), which is only wanted while `wanted` says so: it is asked on the clipboard thread right before `work` would
    /// run, and when it is not `work` does not run and the answer is [`Failure::Withdrawn`]. The payload is not held by the job that waits in the queue but in a place that
    /// the caller empties when it stops waiting or is refused, so what a caller that has gone leaves behind never holds
    /// memory until the thread comes to it. A job that finds the payload gone is [`Failure::Withdrawn`].
    pub fn run_with<P: Send + 'static, T: Send + 'static>(
        &self,
        wanted: impl Fn() -> bool + Send + 'static,
        payload: P,
        work: impl FnOnce(&mut dyn Backend, P) -> Result<T, Failure> + Send + 'static,
    ) -> Result<T, Failure> {
        let parcel = Arc::new(Mutex::new(Some(payload)));
        let queued = Arc::clone(&parcel);

        let result = self.run_within(self.wait, wanted, move |backend| {
            // Taken in its own statement: the lock is not held while the clipboard is written.
            let taken = lock(&queued).take();
            let Some(payload) = taken else {
                return Err(Failure::Withdrawn);
            };

            work(backend, payload)
        });
        // What the job did not take (it was not run, or is still waiting its turn) is dropped here and now.
        drop(lock(&parcel).take());

        result
    }

    /// Starts `watching` on the thread: at once when none runs, else when the one that runs stops, which it is asked to
    /// look again before (so a stop that it decided on just before this call is not the end of the sync that this call is
    /// for). The new one wins over the one that runs, which ends when it has nothing to look at (with a link that started
    /// anew, the old watch of the link that is gone ends and this one, of the link that is there, takes its place), and
    /// over one that was waiting. The thread is started if it is not, and woken from its wait for a job; that wake is not a
    /// job and does not take the place of one.
    pub fn watch(&self, watching: Box<dyn Watching>) {
        {
            let mut install = lock(&self.install);
            install.pending = Some(watching);
            if install.running {
                install.poked = true;
            }
            install.running = true;
        }

        self.send(Message::Wake).ok();
    }

    fn run_within<T: Send + 'static>(
        &self,
        wait: Duration,
        wanted: impl Fn() -> bool + Send + 'static,
        work: impl FnOnce(&mut dyn Backend) -> Result<T, Failure> + Send + 'static,
    ) -> Result<T, Failure> {
        let (reply, answer) = mpsc::channel();
        // Raised when the caller stops waiting, so a job that was queued behind a slow one is not run for nobody.
        let given_up = Arc::new(AtomicBool::new(false));
        let waiting = Arc::clone(&given_up);
        let job: Job = Box::new(move |slot| {
            let result = if waiting.load(Ordering::Acquire) || !wanted() {
                Err(Failure::Withdrawn)
            } else {
                slot.backend().and_then(work)
            };

            // A caller that gave up is not there to read it.
            reply.send(result).ok();
        });
        self.submit(job)?;

        match answer.recv_timeout(wait) {
            Ok(result) => result,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                given_up.store(true, Ordering::Release);

                Err(Failure::TimedOut)
            }
            // The job panicked: its reply went with it.
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(Failure::Failed),
        }
    }

    /// Hands `job` to the thread, starting it (or starting a new one, when the last one is gone) first. A thread that has
    /// a job queued already refuses it ([`Failure::Busy`]) without waiting.
    fn submit(&self, job: Job) -> Result<(), Failure> {
        self.send(Message::Job(job))
    }

    fn send(&self, mut message: Message) -> Result<(), Failure> {
        let mut lane = lock(&self.lane);

        for _ in 0..2 {
            if lane.is_none() {
                *lane = Some(self.start()?);
            }
            let Some(way) = lane.as_ref() else { break };

            // Only this lock raises the count, so what is read here is still true when it is raised.
            let is_job = matches!(message, Message::Job(_));
            if is_job && way.queued.load(Ordering::Acquire) >= QUEUED {
                return Err(Failure::Busy);
            }

            // Counted before it is sent: the thread may take it, and count it taken, at once.
            if is_job {
                way.queued.fetch_add(1, Ordering::AcqRel);
            } else {
                // A nudge that is waiting already will make the thread look at all that was installed (it was installed
                // before this call): another is left out. Raised before the send, lowered by the thread when it takes it.
                if way.nudged.swap(true, Ordering::AcqRel) {
                    return Ok(());
                }
                #[cfg(test)]
                self.nudges.fetch_add(1, Ordering::AcqRel);
            }

            match way.sender.send(message) {
                Ok(()) => return Ok(()),
                // The thread ended (a job panicked on it): the next round starts another.
                Err(mpsc::SendError(back)) => {
                    message = back;
                    *lane = None;
                    // The watch of the thread that ended is gone with it; one that waits to be taken up is for the next.
                    let mut install = lock(&self.install);
                    install.poked = false;
                    install.running = install.pending.is_some();
                }
            }
        }

        Err(Failure::Failed)
    }

    fn start(&self) -> Result<Lane, Failure> {
        let (sender, messages) = mpsc::channel::<Message>();
        let queued = Arc::new(AtomicUsize::new(0));
        let nudged = Arc::new(AtomicBool::new(false));
        let mut slot = Slot {
            open: Arc::clone(&self.open),
            backend: None,
        };

        let (install, taken, nudge) = (Arc::clone(&self.install), Arc::clone(&queued), Arc::clone(&nudged));

        thread::Builder::new()
            .name("clipboard".to_owned())
            .spawn(move || serve(&messages, &taken, &nudge, &mut slot, &install))
            .map_err(|_| Failure::Failed)?;

        Ok(Lane { sender, queued, nudged })
    }
}

/// The loop of the thread: the jobs one at a time, and the ticks of the watch in between, when there is one.
fn serve(
    messages: &mpsc::Receiver<Message>,
    queued: &AtomicUsize,
    nudged: &AtomicBool,
    slot: &mut Slot,
    install: &Mutex<Install>,
) {
    let mut watching: Option<(Box<dyn Watching>, Instant)> = None;

    loop {
        if watching.is_none() {
            watching = lock(install).pending.take().map(|watch| (watch, Instant::now()));
        }

        let next = match &watching {
            Some((_, due)) => messages.recv_timeout(due.saturating_duration_since(Instant::now())),
            None => messages.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected),
        };

        match next {
            Ok(Message::Job(job)) => {
                queued.fetch_sub(1, Ordering::AcqRel);
                // A job that panics loses its reply (its caller is told it failed), not the thread: a job sent while a
                // dying thread still held the queue would be lost with it. The clipboard it held is opened again.
                if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job(slot))).is_err() {
                    slot.backend = None;
                }
            }
            // Nothing to do but go round: a watch that was installed is taken up at the top. The flag goes down before that,
            // so a watch that is installed from now on sends a nudge of its own.
            Ok(Message::Wake) => nudged.store(false, Ordering::Release),
            Err(mpsc::RecvTimeoutError::Timeout) => tick(&mut watching, slot, install),
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// One tick of the watch that is installed. A watch that stops while another was installed over it (`poked`) is replaced by
/// that one, which starts at once.
fn tick(watching: &mut Option<(Box<dyn Watching>, Instant)>, slot: &mut Slot, install: &Mutex<Install>) {
    let Some((watch, due)) = watching.as_mut() else {
        return;
    };

    match watch.tick(slot) {
        Step::Again(after) => *due = Instant::now() + after,
        Step::Stop => {
            let mut state = lock(install);

            if std::mem::take(&mut state.poked) {
                // A watch was installed while this one ran: it takes over (an installed watch is always there to take).
                if let Some(next) = state.pending.take() {
                    *watching = Some((next, Instant::now()));
                } else {
                    *due = Instant::now();
                }
            } else {
                state.running = false;
                *watching = None;
            }
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
