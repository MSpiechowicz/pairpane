//! One control connection to an FTP server, as far as opening it goes: connecting, TLS, signing in, what the server
//! offers, and the data connections it opens. What a connection is then used for is in [`fs`](super::fs).
//!
//! The order of the opening is fixed: the greeting; for FTPS `AUTH TLS`, `PBSZ 0` and `PROT P` (the library does the three
//! together; a certificate the system does not trust ends it there, with nothing sent but the handshake); the sign-in;
//! `TYPE I`; `FEAT`; `OPTS UTF8 ON` and `OPTS MLST ...` when the server lists them; `PWD`. The time the whole takes is
//! [`Timeouts::handshake`](crate::Timeouts); each step waits for the request limit at most.
//!
//! A control socket is given a read and a write limit, and the waits that must end in time are also watched (see
//! [`watch`](super::watch)): a limit of a read does not bound a reply that comes one byte at a time, so a deadline on the
//! clock shuts the connection down. A data socket does not block at all (see [`poll`](super::poll)). A socket that timed
//! out is not used again: the connection is discarded (the caller does that, see [`Leased`](super::lease::Leased)), as one
//! that was in the middle of a transfer.

use std::io;
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use pairpane_core::archive::Password;
use pairpane_core::vfs::RemotePath;
use suppaftp::types::{FileType, FtpError, FtpResult, Mode};
use suppaftp::{RustlsConnector, RustlsFtpStream, Status, TlsConnector, TransferStream};
use tokio::runtime::Handle;
use tokio::sync::watch;

use super::Limits;
use super::error::{code_of, from_ftp};
use super::mlsx;
use super::signin::{Signed, check_password, sign_in};
use super::target::FtpTarget;
use super::tls::{Slot, Tls};
use super::watch::{Cut, Watch, start};
use crate::config::{PoolConfig, Timeouts};
use crate::error::{closed, fail, from_tcp, lost, timed_out};
use crate::runtime::{call, limited};

/// The control connection (plain, or TLS after `AUTH TLS`), which also carries the type of the data connections' streams.
pub(super) type Stream = RustlsFtpStream;

/// A transfer on a data connection: the reply that ends it waits on the control connection.
pub(super) type Transfer = TransferStream<<RustlsConnector as TlsConnector>::Stream>;

/// How long a goodbye may take.
const GOODBYE: Duration = Duration::from_millis(300);

/// What it takes to open a connection to a site, and again later.
pub(super) struct Dial {
    pub(super) target: FtpTarget,
    pub(super) config: Arc<PoolConfig>,
    pub(super) runtime: Handle,
    /// The TLS of FTPS; `None` for plain FTP.
    pub(super) tls: Option<Tls>,
    /// Features of servers that are taken not to be listed (for tests).
    pub(super) hidden: Vec<String>,
    /// What a listing of the site may take.
    pub(super) limits: Limits,
    /// Set when a server refused `EPSV`: the connections that follow start with `PASV`.
    pub(super) pasv_only: Arc<AtomicBool>,
    /// Turns `true` when the site is closed: a connection that is being opened gives up (see [`tcp`]).
    pub(super) closing: watch::Receiver<bool>,
}

/// What the server lists (`FEAT`) that matters here.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Features {
    /// `MLST`: the `MLST` and `MLSD` commands.
    pub(super) machine: bool,
    /// `EPSV`: the extended passive mode, which names no address (the server's own is used).
    pub(super) epsv: bool,
    /// `MFMT`: the time of a file can be set (see [`attrs`](super::attrs)).
    pub(super) mfmt: bool,
    /// `MLST` and `MLSD` give the size and the time of modification: they were asked for and the server took them, or the
    /// server lists them among the facts it has. Only meaningful with `machine`.
    pub(super) facts: bool,
}

/// An open connection that is signed in.
pub(super) struct FtpConn {
    pub(super) stream: Stream,
    pub(super) features: Features,
    /// The connection is TLS (FTPS).
    pub(super) secure: bool,
    /// Why this connection's TLS refused a certificate, if it did.
    slot: Slot,
    /// What shuts the connection down from outside: the watches on it, and the site when it is closed.
    pub(super) cut: Arc<Cut>,
    /// The last time it was used, or put away.
    pub(super) used: Instant,
    request: Duration,
    pasv_only: Arc<AtomicBool>,
}

/// How an attempt to open a connection ended.
pub(super) enum Opened {
    Open {
        conn: Box<FtpConn>,
        /// The folder the server starts in.
        home: String,
    },
    /// The server needs a password (`wrong`: the one given was not accepted).
    Password { wrong: bool },
}

/// The time the opening has left, step by step.
struct Budget {
    end: Instant,
    request: Duration,
}

impl Budget {
    fn new(timeouts: &Timeouts) -> Self {
        Self {
            end: Instant::now() + timeouts.handshake,
            request: timeouts.request,
        }
    }

    /// The limit of the next step: the request limit, or what is left of the handshake if that is less. `TimedOut` when
    /// nothing is left.
    fn step(&self) -> io::Result<Duration> {
        let left = self
            .end
            .checked_duration_since(Instant::now())
            .filter(|left| !left.is_zero())
            .ok_or_else(timed_out)?;

        Ok(left.min(self.request))
    }
}

/// The read and write limit of a socket.
fn limit_socket(socket: &TcpStream, limit: Duration) -> io::Result<()> {
    socket.set_read_timeout(Some(limit))?;
    socket.set_write_timeout(Some(limit))
}

/// [`limit_socket`], for a connection that cannot be used without it.
fn arm(socket: &TcpStream, limit: Duration) -> io::Result<()> {
    limit_socket(socket, limit).map_err(|_| lost())
}

/// The site was closed (never, for a site that is dropped without being closed).
async fn site_closed(closing: &mut watch::Receiver<bool>) {
    if closing.wait_for(|closed| *closed).await.is_err() {
        std::future::pending::<()>().await;
    }
}

/// The TCP connection to the server, as a blocking socket: the name is looked up and the server reached within the
/// connect limit, or until the site is closed (`NotConnected`), whichever is first.
fn tcp(dial: &Dial) -> io::Result<TcpStream> {
    let host = dial.target.host.clone();
    let port = dial.target.port;
    let mut closing = dial.closing.clone();
    let socket = call(
        &dial.runtime,
        limited(dial.config.timeouts.connect, async move {
            tokio::select! {
                socket = tokio::net::TcpStream::connect((host.as_str(), port)) => {
                    let socket = socket.map_err(|error| from_tcp(&error))?;

                    socket.into_std().map_err(|_| lost())
                }
                () = site_closed(&mut closing) => Err(closed()),
            }
        }),
    )?;

    socket.set_nonblocking(false).map_err(|_| lost())?;

    // Small commands and answers: do not wait to fill a packet.
    let _ = socket.set_nodelay(true);

    Ok(socket)
}

/// A data connection to a passive address: within the connect limit, and not blocking (reads of it say that nothing has
/// come, see [`poll`](super::poll), which is also where the limit of the wait for data is). The connection it belongs to
/// can shut it down (`cut`) from now on.
fn data_socket(address: SocketAddr, connect: Duration, cut: &Cut) -> FtpResult<TcpStream> {
    let socket = TcpStream::connect_timeout(&address, connect).map_err(FtpError::ConnectionError)?;

    socket.set_nonblocking(true).map_err(FtpError::ConnectionError)?;

    let _ = socket.set_nodelay(true);

    cut.set_data(socket.try_clone().map_err(FtpError::ConnectionError)?);

    Ok(socket)
}

/// An option the server may refuse: only a failure of the connection is an error. Whether it took it.
fn option(stream: &mut Stream, command: &str) -> FtpResult<bool> {
    match stream.custom_command(command, &[Status::CommandOk]) {
        Ok(_) => Ok(true),
        Err(FtpError::UnexpectedResponse(_)) => Ok(false),
        Err(error) => Err(error),
    }
}

/// The features the server lists (`FEAT`), each as its line says it (`MLST type*;size*;`); none for a server that does not
/// know the command.
///
/// The library's own `feat` reads on after a reply of one line (`211 No features`, which RFC 2389 allows) for lines that
/// never come, and the connection fails when its read times out. So the reply is asked for as one the library does not
/// expect (`214`): it reads every line up to the one that ends the reply (`211 End`) and gives them all in the error.
fn features_listed(stream: &mut Stream) -> FtpResult<Vec<String>> {
    match stream.custom_command("FEAT", &[Status::Help]) {
        Err(FtpError::UnexpectedResponse(reply)) if code_of(&reply) == 211 => {
            let text = String::from_utf8_lossy(&reply.body);
            let lines: Vec<&str> = text.lines().collect();
            let inside = lines.get(1..lines.len().saturating_sub(1)).unwrap_or_default();

            Ok(inside
                .iter()
                .map(|line| line.trim().to_owned())
                .filter(|line| !line.is_empty())
                .collect())
        }
        Ok(_) | Err(FtpError::UnexpectedResponse(_)) => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

/// The folder the server starts in; `/` when it does not say, or says something that is not a path.
fn home_of(stream: &mut Stream) -> FtpResult<String> {
    match stream.pwd() {
        Ok(text) => {
            let trimmed = text.trim_end_matches('/');
            let text = if trimmed.is_empty() { "/" } else { trimmed };

            Ok(RemotePath::new(text).map_or_else(|_| "/".to_owned(), |path| path.to_string()))
        }
        Err(FtpError::UnexpectedResponse(_)) => Ok("/".to_owned()),
        Err(error) => Err(error),
    }
}

/// Opens a connection and signs in with `password`, within the handshake limit however the server paces its replies.
///
/// `register` is given the connection's [`Cut`] as soon as there is one (the TCP connection is made), before anything is
/// said to the server: the site that wants to end the opening from outside (it is closed meanwhile) keeps it. If it fails,
/// so does the opening.
///
/// # Errors
///
/// `InvalidInput` for a password a command line cannot carry; `PermissionDenied` for a certificate that is refused;
/// `Unsupported` for a server that does not do FTPS; `QuotaExceeded` for one that has no room for another connection
/// (`421` at the start); `TimedOut`, `ConnectionRefused`, `NotConnected` and a lost connection as for any server.
pub(super) fn open(
    dial: &Dial,
    password: Option<&Password>,
    register: impl FnOnce(&Arc<Cut>) -> io::Result<()>,
) -> io::Result<Opened> {
    if let Some(password) = password {
        check_password(password)?;
    }

    let budget = Budget::new(&dial.config.timeouts);
    let socket = tcp(dial)?;
    let cut = Arc::new(Cut::new(socket.try_clone().map_err(|_| lost())?));

    register(&cut)?;

    let watch = start(&cut, Instant::now() + budget.step()?);
    let opened = handshake(dial, password, socket, &cut, (&budget, &watch));

    // A watch that fired cut the connection: whatever the steps made of it, it ran out of time.
    if watch.end() {
        return Err(timed_out());
    }

    opened
}

/// The steps of [`open`] on the connected `socket`; each moves the deadline of the `watch` to the end of its own limit.
fn handshake(
    dial: &Dial,
    password: Option<&Password>,
    socket: TcpStream,
    cut: &Arc<Cut>,
    (budget, watch): (&Budget, &Watch),
) -> io::Result<Opened> {
    let timeouts = &dial.config.timeouts;

    arm(&socket, budget.step()?)?;

    let mut stream = Stream::connect_with_stream(socket).map_err(|error| match &error {
        FtpError::UnexpectedResponse(reply) if code_of(reply) == 421 => {
            fail(io::ErrorKind::QuotaExceeded, "the server has too many connections")
        }
        _ => from_ftp(&error, false),
    })?;
    let connect = timeouts.connect;
    let data_cut = Arc::clone(cut);

    stream = stream.passive_stream_builder(move |address| data_socket(address, connect, &data_cut));
    stream.set_passive_nat_workaround(true);

    let slot = match &dial.tls {
        Some(tls) => {
            let (connector, slot) = tls.connector()?;

            stream = stream
                .into_secure(connector, &dial.target.host)
                .map_err(|error| match &error {
                    FtpError::UnexpectedResponse(_) if slot.refusal().is_none() => {
                        fail(io::ErrorKind::Unsupported, "this server does not offer FTPS")
                    }
                    _ => slot.explain(&error, false),
                })?;

            slot
        }
        None => Slot::default(),
    };
    let step = |stream: &Stream| {
        let limit = budget.step()?;

        watch.extend(Instant::now() + limit);

        arm(&stream.get_ref(), limit)
    };
    let fail_with = |error: FtpError| slot.explain(&error, false);

    step(&stream)?;

    match sign_in(&mut stream, &dial.target, password).map_err(fail_with)? {
        Signed::In => {}
        Signed::Ask => return Ok(Opened::Password { wrong: false }),
        Signed::Wrong => return Ok(Opened::Password { wrong: true }),
    }

    step(&stream)?;
    stream.transfer_type(FileType::Binary).map_err(fail_with)?;

    step(&stream)?;

    let listed = features_listed(&mut stream).map_err(fail_with)?;
    let line_of = |name: &str| {
        listed
            .iter()
            .find(|line| {
                line.split_whitespace()
                    .next()
                    .is_some_and(|first| first.eq_ignore_ascii_case(name))
            })
            .filter(|_| !dial.hidden.iter().any(|hidden| hidden.eq_ignore_ascii_case(name)))
    };
    let has = |name: &str| line_of(name).is_some();
    let mut features = Features {
        machine: has("MLST"),
        epsv: has("EPSV") && !dial.pasv_only.load(Ordering::Relaxed),
        mfmt: has("MFMT"),
        facts: false,
    };

    if has("UTF8") {
        step(&stream)?;
        option(&mut stream, "OPTS UTF8 ON").map_err(fail_with)?;
    }

    if features.machine {
        step(&stream)?;

        // A server that refuses the choice of facts may still give the two a move compares by default.
        let chosen = option(&mut stream, "OPTS MLST type;size;modify;UNIX.mode;").map_err(fail_with)?;

        features.facts = mlsx::facts_in_use(chosen, line_of("MLST").map(String::as_str));
    }

    stream.set_mode(if features.epsv {
        Mode::ExtendedPassive
    } else {
        Mode::Passive
    });

    step(&stream)?;

    let home = home_of(&mut stream).map_err(fail_with)?;

    arm(&stream.get_ref(), timeouts.request)?;

    Ok(Opened::Open {
        conn: Box::new(FtpConn {
            stream,
            features,
            secure: dial.tls.is_some(),
            slot,
            cut: Arc::clone(cut),
            used: Instant::now(),
            request: timeouts.request,
            pasv_only: Arc::clone(&dial.pasv_only),
        }),
        home,
    })
}

impl FtpConn {
    /// The server tells a file's exact size and time over this connection: it has `MLST` and its facts include both.
    pub(super) fn exact(&self) -> bool {
        self.features.machine && self.features.facts
    }

    /// What `error` of this connection says (see [`Slot::explain`]).
    pub(super) fn explain(&self, error: &FtpError, looks: bool) -> io::Error {
        self.slot.explain(error, looks)
    }

    /// `error` of a data connection, or the refusal of the certificate.
    pub(super) fn refine(&self, error: io::Error) -> io::Error {
        self.slot.refine(error)
    }

    /// Runs a call that opens a data connection. A server that does not know `EPSV` (or the protocol of its address) is
    /// asked with `PASV` instead, once, and this connection (and the ones that follow) keep to it.
    pub(super) fn data<T>(&mut self, op: impl Fn(&mut Stream) -> FtpResult<T>) -> FtpResult<T> {
        match op(&mut self.stream) {
            Err(FtpError::UnexpectedResponse(reply))
                if self.features.epsv && matches!(code_of(&reply), 500 | 502 | 522) =>
            {
                self.features.epsv = false;
                self.pasv_only.store(true, Ordering::Relaxed);
                self.stream.set_mode(Mode::Passive);

                op(&mut self.stream)
            }
            other => other,
        }
    }

    /// A watch on the connection: it is shut down when `limit` has passed, unless the watch is ended first.
    pub(super) fn watch(&self, limit: Duration) -> Watch {
        start(&self.cut, Instant::now() + limit)
    }

    /// The limit of one exchange on the control connection.
    pub(super) fn request(&self) -> Duration {
        self.request
    }

    /// Asks whether the server is still there (within the request limit, and the site can shut it down meanwhile).
    pub(super) fn probe(&mut self) -> bool {
        let watch = self.watch(self.request);
        let alive = arm(&self.stream.get_ref(), self.request).is_ok() && self.stream.noop().is_ok();

        alive && !watch.end()
    }

    /// Says goodbye, without waiting for long.
    pub(super) fn goodbye(mut self) {
        let _watch = self.watch(GOODBYE);

        if arm(&self.stream.get_ref(), GOODBYE).is_ok() {
            let _ = self.stream.quit();
        }
    }
}
