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

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, TrySendError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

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

/// The clipboard of the thread, opened when a job first needs it (and again when opening failed).
struct Slot {
    open: Factory,
    backend: Option<Box<dyn Backend>>,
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
    jobs: Mutex<Option<mpsc::SyncSender<Job>>>,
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
            jobs: Mutex::new(None),
        }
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
    fn submit(&self, mut job: Job) -> Result<(), Failure> {
        let mut jobs = lock(&self.jobs);

        for _ in 0..2 {
            if jobs.is_none() {
                *jobs = Some(self.start()?);
            }
            let Some(sender) = jobs.as_ref() else { break };

            match sender.try_send(job) {
                Ok(()) => return Ok(()),
                Err(TrySendError::Full(_)) => return Err(Failure::Busy),
                // The thread ended (a job panicked on it): the next round starts another.
                Err(TrySendError::Disconnected(back)) => {
                    job = back;
                    *jobs = None;
                }
            }
        }

        Err(Failure::Failed)
    }

    fn start(&self) -> Result<mpsc::SyncSender<Job>, Failure> {
        let (sender, jobs) = mpsc::sync_channel::<Job>(QUEUED);
        let mut slot = Slot {
            open: Arc::clone(&self.open),
            backend: None,
        };

        thread::Builder::new()
            .name("clipboard".to_owned())
            .spawn(move || {
                for job in jobs {
                    job(&mut slot);
                }
            })
            .map_err(|_| Failure::Failed)?;

        Ok(sender)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
