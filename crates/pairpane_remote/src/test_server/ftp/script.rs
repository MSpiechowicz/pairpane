//! A plain-FTP server that answers with what a test wrote down: for the tests of how the client treats a hostile or odd
//! server (a listing that never ends, a PASV answer that names another machine, a size that is wrong, a reply that
//! carries text the client must not repeat). It keeps no files and no state: every command gets its canned answer.
//!
//! ```ignore
//! let server = Script::new()
//!     .features(&[])
//!     .listing("drwxr-xr-x 1 u g 0 Jan 01 2024 docs\r\n")
//!     .pasv_address([10, 0, 0, 1])
//!     .start();
//! ```

use std::collections::HashMap;
use std::collections::HashSet;
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use super::HOST;
use super::script_writes::{WriteLog, Writes};
use super::session;

/// Bytes a data connection sends.
#[derive(Clone, Debug)]
pub enum Payload {
    Bytes(Vec<u8>),
    /// `line`, `times` times over: a huge listing without holding it in memory (with `u64::MAX` it does not end until the
    /// client hangs up).
    Repeat {
        line: Vec<u8>,
        times: u64,
    },
}

impl Payload {
    /// How many bytes it is (saturating).
    pub fn len(&self) -> u64 {
        match self {
            Self::Bytes(bytes) => bytes.len() as u64,
            Self::Repeat { line, times } => (line.len() as u64).saturating_mul(*times),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl From<Vec<u8>> for Payload {
    fn from(bytes: Vec<u8>) -> Self {
        Self::Bytes(bytes)
    }
}

impl From<&[u8]> for Payload {
    fn from(bytes: &[u8]) -> Self {
        Self::Bytes(bytes.to_vec())
    }
}

impl From<&str> for Payload {
    fn from(text: &str) -> Self {
        Self::Bytes(text.as_bytes().to_vec())
    }
}

/// What the scripted server says and sends; built with the methods below, then [`start`](Self::start)ed.
///
/// Without more, the server greets with `220`, takes any user and password, lists the features `EPSV`, `SIZE`, `MDTM`
/// and `MLST`, has `/` as its folder, and answers `PASV`/`EPSV` with a data port on `127.0.0.1` that serves the payload
/// of the data command that follows (`LIST` and `NLST` the listing, `MLSD` the MLSD listing, `RETR` the file, `STOR`
/// takes the upload and keeps only a log of it; see [`script_writes`](super::script_writes)). The commands that change
/// things (`RNFR`, `RNTO`, `MKD`, `DELE`, `RMD`, `SITE`, `MFMT`) are answered with success.
#[derive(Clone, Debug)]
pub struct Script {
    pub(super) greeting: String,
    pub(super) replies: HashMap<String, String>,
    pub(super) hang_ups: HashMap<String, String>,
    pub(super) features: Vec<String>,
    pub(super) listing: Payload,
    pub(super) mlsd: Payload,
    pub(super) file: Payload,
    pub(super) size: Option<u64>,
    pub(super) pasv_ip: [u8; 4],
    pub(super) transfer_end: String,
    pub(super) stall_after: Option<u64>,
    pub(super) sentinel: Option<String>,
    pub(super) trickle_greeting: bool,
    /// The control connections after this many (counted from the first) greet like [`trickle_greeting`](Self::trickle_greeting).
    pub(super) trickle_greeting_after: Option<usize>,
    pub(super) trickled: HashSet<String>,
    pub(super) trickle_end: bool,
    pub(super) hang_up_after_data: bool,
    pub(super) end_after_close: bool,
    pub(super) max_connections: usize,
    pub(super) writes: Writes,
}

impl Default for Script {
    fn default() -> Self {
        Self {
            greeting: "220 ready".to_owned(),
            replies: HashMap::new(),
            hang_ups: HashMap::new(),
            features: ["EPSV", "MLST type*;size*;modify*;UNIX.mode*;", "SIZE", "MDTM"]
                .map(str::to_owned)
                .to_vec(),
            listing: Payload::Bytes(Vec::new()),
            mlsd: Payload::Bytes(Vec::new()),
            file: Payload::Bytes(Vec::new()),
            size: None,
            pasv_ip: [127, 0, 0, 1],
            transfer_end: "226 Transfer complete".to_owned(),
            stall_after: None,
            sentinel: None,
            trickle_greeting: false,
            trickle_greeting_after: None,
            trickled: HashSet::new(),
            trickle_end: false,
            hang_up_after_data: false,
            end_after_close: false,
            max_connections: usize::MAX,
            writes: Writes::default(),
        }
    }
}

impl Script {
    pub fn new() -> Self {
        Self::default()
    }

    /// The greeting, a whole reply line (`220 hello`).
    pub fn greeting(mut self, line: &str) -> Self {
        self.greeting = line.to_owned();

        self
    }

    /// The reply to the command `verb` (`PWD`, `USER`, `TYPE`…), in place of the canned one: whole lines, `\r\n` between
    /// them for a multi-line reply. For `LIST`, `NLST`, `MLSD` and `RETR` it is the first reply (`150 …`): a reply that
    /// does not begin with `1` ends the command with no data. For `PASV` and `EPSV` the data port is opened all the same.
    pub fn reply(mut self, verb: &str, text: &str) -> Self {
        self.replies.insert(verb.to_ascii_uppercase(), text.to_owned());

        self
    }

    /// Sends `text` to the command `verb` and then hangs up on the control connection (`421` in the middle of a session).
    pub fn hang_up_on(mut self, verb: &str, text: &str) -> Self {
        self.hang_ups.insert(verb.to_ascii_uppercase(), text.to_owned());

        self
    }

    /// What `FEAT` lists (each without the leading space); none makes it answer `211 No features`.
    pub fn features(mut self, features: &[&str]) -> Self {
        self.features = features.iter().map(|feature| (*feature).to_owned()).collect();

        self
    }

    /// What `LIST` and `NLST` send.
    pub fn listing(mut self, payload: impl Into<Payload>) -> Self {
        self.listing = payload.into();

        self
    }

    /// What `MLSD` sends.
    pub fn mlsd(mut self, payload: impl Into<Payload>) -> Self {
        self.mlsd = payload.into();

        self
    }

    /// What `RETR` sends, whatever file is named.
    pub fn file(mut self, payload: impl Into<Payload>) -> Self {
        self.file = payload.into();

        self
    }

    /// What `SIZE` says, when it is not the length of [`file`](Self::file) (more or fewer bytes than will come).
    pub fn size(mut self, size: u64) -> Self {
        self.size = Some(size);

        self
    }

    /// The address `PASV` names (`227 …(10,0,0,1,p1,p2)`); the data port itself stays on `127.0.0.1`, which is where a
    /// client that ignores the address (as it should) connects.
    pub fn pasv_address(mut self, address: [u8; 4]) -> Self {
        self.pasv_ip = address;

        self
    }

    /// The reply after the data of `LIST`, `NLST`, `MLSD` and `RETR`, in place of `226 Transfer complete` (`426 …`).
    pub fn transfer_end(mut self, line: &str) -> Self {
        self.transfer_end = line.to_owned();

        self
    }

    /// Sends the first `bytes` of a data connection and then sends nothing more, without closing it, until the server
    /// stops: a stalled server.
    pub fn stall_data_after(mut self, bytes: u64) -> Self {
        self.stall_after = Some(bytes);

        self
    }

    /// Adds `text` to the end of every reply line that begins with a code (`250 ok SENTINEL`), canned or not: what a
    /// test looks for in the client's errors, which must not repeat what a server says.
    pub fn sentinel(mut self, text: &str) -> Self {
        self.sentinel = Some(text.to_owned());

        self
    }

    /// Greets with a reply that never ends: `220-` and then one byte every [`TRICKLE`](super::session::TRICKLE), for as long
    /// as the client listens. No read of the client waits long, and the reply is never complete.
    pub fn trickle_greeting(mut self) -> Self {
        self.trickle_greeting = true;

        self
    }

    /// Greets the first `connections` control connections as usual and every one after them with a reply that never ends
    /// (see [`trickle_greeting`](Self::trickle_greeting)): a server that stops answering while a site is in use, and a
    /// client that opens one more connection finds it out.
    pub fn trickle_greeting_after(mut self, connections: usize) -> Self {
        self.trickle_greeting_after = Some(connections);

        self
    }

    /// Answers the command `verb` the same way: a first reply that never ends (see [`trickle_greeting`](Self::trickle_greeting)).
    pub fn trickle_reply(mut self, verb: &str) -> Self {
        self.trickled.insert(verb.to_ascii_uppercase());

        self
    }

    /// Sends the reply after the data of `LIST`, `NLST`, `MLSD` and `RETR` the same way: one byte at a time, without end.
    pub fn trickle_transfer_end(mut self) -> Self {
        self.trickle_end = true;

        self
    }

    /// Hangs up on the control connection after the data of `LIST`, `NLST`, `MLSD` and `RETR`, in place of the closing reply
    /// (a connection that a firewall dropped while the data was on its way).
    pub fn hang_up_after_data(mut self) -> Self {
        self.hang_up_after_data = true;

        self
    }

    /// Sends the reply after the data of `LIST`, `NLST`, `MLSD` and `RETR` only once the client has closed the data
    /// connection (which the server closes its own side of first, so that the client sees the end): a server that waits for
    /// the close, as some do.
    pub fn end_after_client_closes(mut self) -> Self {
        self.end_after_close = true;

        self
    }

    /// At most `most` control connections at a time: one that would be over gets `421` for a greeting. Can be changed while
    /// the server runs ([`ScriptServer::allow_connections`]).
    pub fn max_connections(mut self, most: usize) -> Self {
        self.max_connections = most;

        self
    }

    /// Starts the server on a port of `127.0.0.1`.
    pub fn start(self) -> ScriptServer {
        let listener = TcpListener::bind((HOST, 0)).expect("a port");
        let port = listener.local_addr().expect("an address").port();
        let shared = Arc::new(Shared::default());

        shared.max_connections.store(self.max_connections, Ordering::Relaxed);

        let script = Arc::new(self);
        let (kept, accepted) = (Arc::clone(&shared), Arc::clone(&shared));

        thread::spawn(move || {
            for stream in listener.incoming() {
                if accepted.stopping.load(Ordering::Acquire) {
                    return;
                }

                let Ok(stream) = stream else { continue };

                let ordinal = accepted.connections.fetch_add(1, Ordering::Relaxed) + 1;

                if let Ok(copy) = stream.try_clone() {
                    accepted.sockets.lock().expect("sockets").push(copy);
                }

                let (script, shared) = (Arc::clone(&script), Arc::clone(&accepted));

                thread::spawn(move || session::serve(stream, &script, &shared, ordinal));
            }
        });

        ScriptServer { port, shared: kept }
    }
}

/// What the sessions share with the test.
#[derive(Default)]
pub(super) struct Shared {
    pub(super) stopping: AtomicBool,
    pub(super) connections: AtomicUsize,
    pub(super) data_connections: AtomicUsize,
    /// Control connections being served now, and the most that are let in.
    pub(super) live: AtomicUsize,
    pub(super) max_connections: AtomicUsize,
    pub(super) commands: Mutex<Vec<String>>,
    pub(super) writes: WriteLog,
    sockets: Mutex<Vec<TcpStream>>,
}

/// A running scripted server. Dropping it stops it and hangs up on its clients.
pub struct ScriptServer {
    port: u16,
    pub(super) shared: Arc<Shared>,
}

impl ScriptServer {
    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn host(&self) -> &'static str {
        HOST
    }

    /// Every command line received so far, over all connections, in order (`PASS` with its password).
    pub fn commands(&self) -> Vec<String> {
        self.shared.commands.lock().expect("commands").clone()
    }

    /// Control connections accepted.
    pub fn connections(&self) -> usize {
        self.shared.connections.load(Ordering::Relaxed)
    }

    /// Data connections accepted.
    pub fn data_connections(&self) -> usize {
        self.shared.data_connections.load(Ordering::Relaxed)
    }

    /// Lets in `most` control connections at a time from now on (see [`Script::max_connections`]).
    pub fn allow_connections(&self, most: usize) {
        self.shared.max_connections.store(most, Ordering::Relaxed);
    }
}

impl Drop for ScriptServer {
    fn drop(&mut self) {
        self.shared.stopping.store(true, Ordering::Release);

        for socket in self.shared.sockets.lock().expect("sockets").drain(..) {
            let _ = socket.shutdown(Shutdown::Both);
        }

        // Wakes the thread that waits for a connection, so that it sees the flag and ends.
        let _ = TcpStream::connect((HOST, self.port));
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Read, Write};

    use super::super::probe::{connect, wait_until_stopped};
    use super::*;

    fn line(control: &mut BufReader<TcpStream>) -> String {
        let mut line = String::new();

        control.read_line(&mut line).expect("a line");

        line.trim_end().to_owned()
    }

    fn send(control: &mut BufReader<TcpStream>, command: &str) {
        control
            .get_mut()
            .write_all(format!("{command}\r\n").as_bytes())
            .expect("sent");
    }

    /// The port named by a `227` reply.
    fn pasv_port(reply: &str) -> u16 {
        let inside = &reply[reply.find('(').expect("a bracket") + 1..reply.find(')').expect("a bracket")];
        let numbers: Vec<u16> = inside
            .split(',')
            .map(|number| number.parse().expect("a number"))
            .collect();

        numbers[4] * 256 + numbers[5]
    }

    #[test]
    fn greets_and_serves_a_listing_over_a_data_connection() {
        let server = Script::new()
            .features(&[])
            .pasv_address([10, 0, 0, 1])
            .listing("-rw-r--r-- 1 u g 5 Jan 01 2024 a.txt\r\n")
            .sentinel("SENTINEL")
            .start();
        let mut control = connect(server.port());

        assert_eq!(line(&mut control), "220 ready SENTINEL");

        send(&mut control, "FEAT");

        assert_eq!(line(&mut control), "211 No features SENTINEL");

        send(&mut control, "PASV");

        let reply = line(&mut control);

        assert!(reply.starts_with("227 ") && reply.contains("(10,0,0,1,"), "{reply}");

        let mut data = TcpStream::connect((HOST, pasv_port(&reply))).expect("data connection");

        send(&mut control, "LIST");

        assert!(line(&mut control).starts_with("150 "));

        let mut text = String::new();

        data.read_to_string(&mut text).expect("a listing");

        assert_eq!(text, "-rw-r--r-- 1 u g 5 Jan 01 2024 a.txt\r\n");
        assert!(line(&mut control).starts_with("226 "));
        assert_eq!(server.commands(), ["FEAT", "PASV", "LIST"]);
        assert_eq!(server.data_connections(), 1);
    }

    #[test]
    fn hangs_up_with_a_421_and_stops_when_dropped() {
        let server = Script::new().hang_up_on("PWD", "421 going away").start();
        let port = server.port();
        let mut control = connect(port);

        line(&mut control);
        send(&mut control, "PWD");

        assert_eq!(line(&mut control), "421 going away");
        assert_eq!(control.read_line(&mut String::new()).expect("end"), 0);

        drop(server);

        wait_until_stopped(port);
    }
}
