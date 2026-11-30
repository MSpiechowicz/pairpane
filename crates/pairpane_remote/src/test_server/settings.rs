//! What a test server is told to be like ([`Settings`]) and what it counts for the tests to look at ([`Counts`]).

use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use russh::keys::PublicKey;

/// What the server is like.
#[derive(Clone)]
pub struct Settings {
    /// The password it accepts; `None` turns password sign-in off.
    pub password: Option<String>,
    /// Whether the same password is also taken as the answer to one hidden keyboard-interactive prompt.
    pub keyboard_interactive: bool,
    /// A two-step sign-in: the keyboard-interactive password is followed by a second hidden prompt (`Verification
    /// code:`), and the password method is off. The answers to the second prompt are in `counts.verification`.
    pub two_step: bool,
    /// The public key it accepts; `None` turns key sign-in off.
    pub authorized_key: Option<PublicKey>,
    /// How many entries a READDIR answer holds.
    pub page_size: usize,
    /// How long each READDIR answer is held back.
    pub page_delay: Duration,
    /// Paths (`/a/b`) whose OPENDIR, REMOVE, RMDIR, MKDIR, RENAME (from there) and OPEN for writing are never answered.
    pub stalled: Vec<String>,
    /// The most bytes a READ answers with (the server sends less than was asked for); `None` for no limit.
    pub short_reads: Option<usize>,
    /// Whether READ is never answered.
    pub stall_reads: bool,
    /// A READ at or after this offset fails (the server could not read the file there); `None` for no failure.
    pub fail_reads_from: Option<u64>,
    /// After this many READ requests on a connection, READ waits (see [`Counts::release_reads`]); `None` for no limit.
    pub stall_reads_after: Option<usize>,
    /// Whether WRITE waits (and with it, being a server that answers one request at a time, everything after it) until
    /// [`Counts::release_writes`]: a test that never releases has a server that never answers.
    pub stall_writes: bool,
    /// A WRITE at or after this offset fails (the disk is full, say); `None` for no failure.
    pub fail_writes_from: Option<u64>,
    /// Whether SETSTAT, FSETSTAT and `lsetstat@openssh.com` are refused (`PermissionDenied`).
    pub refuse_setstat: bool,
    /// Whether the server does not offer `fsync@openssh.com` (an old OpenSSH, or another server).
    pub no_fsync: bool,
    /// Whether the server does not offer `lsetstat@openssh.com` (older OpenSSH versions).
    pub no_lsetstat: bool,
    /// Whether RENAME replaces what is at the new name (a server that maps it to a replacing call), where OpenSSH's does
    /// not: it links the file to the new name, which fails when the name is taken.
    pub replacing_rename: bool,
    /// The OpenSSH `sftp-server` to serve SFTP with, instead of this server's own service: the subsystem runs it (as
    /// `sftp-server -d <root>`) and pipes the channel to it. It is not confined to the root (its paths are the machine's:
    /// a test names them from the root), and none of the other settings or counts reach it. Test-only.
    pub sftp_server: Option<PathBuf>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            password: Some("correct horse".to_owned()),
            keyboard_interactive: false,
            two_step: false,
            authorized_key: None,
            page_size: 100,
            page_delay: Duration::ZERO,
            stalled: Vec::new(),
            short_reads: None,
            stall_reads: false,
            fail_reads_from: None,
            stall_reads_after: None,
            stall_writes: false,
            fail_writes_from: None,
            refuse_setstat: false,
            no_fsync: false,
            no_lsetstat: false,
            replacing_rename: false,
            sftp_server: None,
        }
    }
}

/// What the server counts, for the tests to look at.
#[derive(Default)]
pub struct Counts {
    /// Connections accepted.
    pub connections: AtomicUsize,
    /// READDIR answers sent.
    pub pages: AtomicUsize,
    /// Files open now (for reading or writing), over all connections; a connection that ends lets go of its files.
    pub open_handles: AtomicUsize,
    /// READ requests received (before they are answered, or stalled).
    pub reads: AtomicUsize,
    /// Whether the READ requests that wait because of `stall_reads_after` are answered.
    pub reads_released: AtomicBool,
    /// REMOVE and RMDIR requests received (before they are answered, or stalled).
    pub removes: AtomicUsize,
    /// RMDIR requests received (they are in `removes` as well).
    pub rmdirs: AtomicUsize,
    /// MKDIR requests received (before they are answered, or stalled).
    pub mkdirs: AtomicUsize,
    /// WRITE requests that arrived at the server (before they are answered, or stalled).
    pub writes: AtomicUsize,
    /// Whether the WRITE requests that wait because of `stall_writes` are answered.
    pub writes_released: AtomicBool,
    /// WRITE requests that have arrived and are not answered, now.
    pub writes_in_flight: AtomicUsize,
    /// The most WRITE requests that were on their way at once (the server reads ahead of the one it answers).
    pub max_writes_in_flight: AtomicUsize,
    /// `fsync@openssh.com` requests received.
    pub fsyncs: AtomicUsize,
    /// RENAME requests received (before they are answered, or stalled).
    pub renames: AtomicUsize,
    /// Connections that were hung up on at once, because the server was told to stop taking them.
    pub refused: AtomicUsize,
    /// Every password the server was offered (as a password or as the answer to a prompt), in order.
    pub passwords: Mutex<Vec<String>>,
    /// Every answer to the second prompt of a two-step sign-in, in order.
    pub verification: Mutex<Vec<String>>,
}

impl Counts {
    /// Lets the READ requests that wait because of `stall_reads_after` (and those to come) be answered.
    pub fn release_reads(&self) {
        self.reads_released.store(true, Ordering::Release);
    }

    /// Lets the WRITE requests that wait because of `stall_writes` (and those to come) be answered.
    pub fn release_writes(&self) {
        self.writes_released.store(true, Ordering::Release);
    }

    /// The passwords offered so far.
    pub fn offered(&self) -> Vec<String> {
        self.passwords.lock().expect("passwords").clone()
    }
}
