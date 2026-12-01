//! One control connection of the scripted server ([`Script`]): reads commands, answers with the script's replies, and
//! sends the script's data on a passive data connection.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::Ordering;
use std::thread;
use std::time::{Duration, Instant};

use super::HOST;
use super::script::{Payload, Script, Shared};
use super::script_writes::success;

/// The longest command line read; a longer one is read to its end and dropped, so a client cannot make the server hold it.
const MAX_LINE: u64 = 8192;

/// How long a data connection is waited for after `PASV`.
const DATA_WAIT: Duration = Duration::from_secs(10);

/// How long the closing reply waits for the client to close the data connection, for a script that waits for it.
const CLOSE_WAIT: Duration = Duration::from_secs(4);

/// How much goes out in one write on a data connection.
pub(super) const CHUNK: usize = 16 * 1024;

/// How long a reply that is sent a byte at a time waits between two bytes: less than any limit a client puts on a read.
pub(super) const TRICKLE: Duration = Duration::from_millis(50);

/// Serves one control connection until it ends or the server stops.
/// `ordinal` is the place of this connection among the ones the server accepted, from 1.
pub(super) fn serve(stream: TcpStream, script: &Script, shared: &Shared, ordinal: usize) {
    let Ok(writer) = stream.try_clone() else { return };
    let mut session = Session {
        script,
        shared,
        writer,
        data: None,
        folder: "/".to_owned(),
    };
    let mut reader = BufReader::new(stream);

    // Counted while the session lasts; a connection over the most is turned away.
    let _live = Live::enter(shared);

    if shared.live.load(Ordering::Acquire) > shared.max_connections.load(Ordering::Relaxed) {
        session.say("421 Too many users");

        let _ = session.writer.shutdown(Shutdown::Both);

        return;
    }

    if script.trickle_greeting || script.trickle_greeting_after.is_some_and(|after| ordinal > after) {
        return session.trickle("220-");
    }

    session.say(&script.greeting);

    while let Some(line) = read_command(&mut reader) {
        if shared.stopping.load(Ordering::Acquire) {
            return;
        }

        shared.commands.lock().expect("commands").push(line.clone());

        let (verb, argument) = line.split_once(' ').unwrap_or((&line, ""));
        let verb = verb.to_ascii_uppercase();

        if let Some(text) = script.hang_ups.get(&verb) {
            session.say(text);

            let _ = session.writer.shutdown(Shutdown::Both);

            return;
        }

        if !session.command(&verb, argument) {
            let _ = session.writer.shutdown(Shutdown::Both);

            return;
        }
    }
}

/// A control connection that is being served.
struct Live<'a>(&'a Shared);

impl<'a> Live<'a> {
    fn enter(shared: &'a Shared) -> Self {
        shared.live.fetch_add(1, Ordering::AcqRel);

        Self(shared)
    }
}

impl Drop for Live<'_> {
    fn drop(&mut self) {
        self.0.live.fetch_sub(1, Ordering::AcqRel);
    }
}

/// The next command line (without its end), or `None` at the end of the connection.
fn read_command(reader: &mut BufReader<TcpStream>) -> Option<String> {
    let mut line = Vec::new();

    loop {
        let before = line.len();
        let read = reader.by_ref().take(MAX_LINE).read_until(b'\n', &mut line).ok()?;

        if read == 0 {
            return None;
        }

        if line.ends_with(b"\n") {
            break;
        }

        // Too long: keep reading to its end, and keep none of it.
        if line.len() as u64 >= MAX_LINE {
            line.clear();

            let mut rest = Vec::new();

            loop {
                rest.clear();

                match reader.by_ref().take(MAX_LINE).read_until(b'\n', &mut rest) {
                    Ok(0) | Err(_) => return None,
                    Ok(_) if rest.ends_with(b"\n") => break,
                    Ok(_) => {}
                }
            }

            return Some(String::new());
        }

        if line.len() == before {
            return None;
        }
    }

    Some(String::from_utf8_lossy(&line).trim_end_matches(['\r', '\n']).to_owned())
}

pub(super) struct Session<'a> {
    pub(super) script: &'a Script,
    pub(super) shared: &'a Shared,
    writer: TcpStream,
    /// The data listener opened by the last `PASV` or `EPSV`.
    pub(super) data: Option<TcpListener>,
    /// The folder the last successful `CWD` went into (as it was asked): what `PWD` says, as a server that keeps the path says it.
    folder: String,
}

impl Session<'_> {
    /// Sends `text` (whole lines, with the script's sentinel on the lines that begin with a code).
    pub(super) fn say(&mut self, text: &str) {
        let mut out = String::new();

        for line in text.lines() {
            out.push_str(line);

            let coded = line.len() >= 4
                && line.as_bytes()[..3].iter().all(u8::is_ascii_digit)
                && matches!(line.as_bytes()[3], b' ' | b'-');

            if let (Some(sentinel), true) = (&self.script.sentinel, coded) {
                out.push(' ');
                out.push_str(sentinel);
            }

            out.push_str("\r\n");
        }

        let _ = self.writer.write_all(out.as_bytes());
    }

    /// Sends `start` and then a byte at a time, for as long as the client listens or the server runs: a reply without end,
    /// whose every read of the client returns in time.
    fn trickle(&mut self, start: &str) {
        if self.writer.write_all(start.as_bytes()).is_err() {
            return;
        }

        while !self.shared.stopping.load(Ordering::Acquire) {
            if self.writer.write_all(b"x").is_err() {
                return;
            }

            thread::sleep(TRICKLE);
        }
    }

    /// The script's reply to `verb`, or `default`.
    fn reply(&mut self, verb: &str, default: &str) {
        self.replied(verb, default);
    }

    /// Sends the reply to `verb` as [`reply`](Self::reply) does; what was sent.
    pub(super) fn replied(&mut self, verb: &str, default: &str) -> String {
        if self.script.trickled.contains(verb) {
            self.trickle("250-");

            return String::new();
        }

        let text = self
            .script
            .answer(verb, self.shared)
            .unwrap_or_else(|| default.to_owned());

        self.say(&text);

        text
    }

    /// Answers one command; whether the connection goes on.
    fn command(&mut self, verb: &str, argument: &str) -> bool {
        if self.script.writes.is_missing(verb, argument) {
            self.say("550 No such file or folder");

            return true;
        }

        match verb {
            "QUIT" => {
                self.reply(verb, "221 Goodbye");

                return false;
            }
            "USER" => self.reply(verb, "331 Password required"),
            "PASS" => self.reply(verb, "230 Signed in"),
            "SYST" => self.reply(verb, "215 UNIX Type: L8"),
            "FEAT" => {
                let text = if self.script.features.is_empty() {
                    "211 No features".to_owned()
                } else {
                    let lines: Vec<String> = self
                        .script
                        .features
                        .iter()
                        .map(|feature| format!(" {feature}"))
                        .collect();

                    format!("211-Features:\r\n{}\r\n211 End", lines.join("\r\n"))
                };

                self.reply(verb, &text);
            }
            "OPTS" | "TYPE" | "NOOP" => self.reply(verb, "200 Done"),
            "PWD" => {
                let text = format!("257 \"{}\" is the current folder", self.folder.replace('"', "\"\""));

                self.reply(verb, &text);
            }
            "CWD" => {
                if self.replied(verb, "250 Done").starts_with('2') && argument.starts_with('/') {
                    argument.clone_into(&mut self.folder);
                }
            }
            "CDUP" => self.reply(verb, "250 Done"),
            "SIZE" => self.reply(verb, &format!("213 {}", self.size_now())),
            "MDTM" => self.reply(verb, "213 20240102030405"),
            "MLST" => {
                let size = self.size_now();

                self.reply(
                    verb,
                    &format!(
                        "250-Listing\r\n type=file;size={size};modify=20240102030405;UNIX.mode=0644; {argument}\r\n250 End"
                    ),
                );
            }
            "PASV" | "EPSV" => self.passive(verb),
            "LIST" | "NLST" => self.transfer(verb, &self.script.listing.clone()),
            "MLSD" => self.transfer(verb, &self.script.mlsd.clone()),
            "RETR" => self.transfer(verb, &self.script.file.clone()),
            "STOR" => self.store(argument),
            "RNFR" | "RNTO" | "MKD" | "DELE" | "RMD" | "SITE" | "MFMT" => self.reply(verb, &success(verb, argument)),
            _ => self.reply(verb, "502 Not implemented"),
        }

        true
    }

    /// Opens the data listener and says where it is.
    fn passive(&mut self, verb: &str) {
        let Ok(listener) = TcpListener::bind((HOST, 0)) else {
            return self.say("425 No data port");
        };
        let port = listener.local_addr().map_or(0, |addr| addr.port());
        let text = if verb == "EPSV" {
            format!("229 Entering Extended Passive Mode (|||{port}|)")
        } else {
            let [a, b, c, d] = self.script.pasv_ip;

            format!(
                "227 Entering Passive Mode ({a},{b},{c},{d},{},{})",
                port / 256,
                port % 256
            )
        };

        self.data = Some(listener);
        self.reply(verb, &text);
    }

    /// The data command `verb`: the first reply, the payload on the data connection, the closing reply.
    fn transfer(&mut self, verb: &str, payload: &Payload) {
        let listener = self.data.take();

        self.reply(verb, "150 Opening the data connection");

        // A first reply other than `1xx` (set by the script) ends the command.
        if !self.script.replies.get(verb).is_none_or(|text| text.starts_with('1')) {
            return;
        }

        let Some(data) = listener.and_then(|listener| self.accept(&listener)) else {
            return self.say("425 No data connection");
        };

        self.shared.data_connections.fetch_add(1, Ordering::Relaxed);

        let finished = self.send(&data, payload);

        if self.script.end_after_close && finished {
            // Our side is closed, and the client's is waited for: the reply comes after it (or after the limit, for a client
            // that never closes).
            let _ = data.shutdown(Shutdown::Write);

            self.await_close(&data);
        }

        let _ = data.shutdown(Shutdown::Both);

        if !finished {
            return;
        }

        let end = self.script.transfer_end.clone();

        self.end_reply(&end);
    }

    /// The reply that closes a data command: `end`, or what the script does in its place.
    pub(super) fn end_reply(&mut self, end: &str) {
        if self.script.hang_up_after_data {
            let _ = self.writer.shutdown(Shutdown::Both);
        } else if self.script.trickle_end {
            self.trickle("226-");
        } else {
            self.say(end);
        }
    }

    /// The client's data connection, waiting for it up to [`DATA_WAIT`].
    pub(super) fn accept(&self, listener: &TcpListener) -> Option<TcpStream> {
        listener.set_nonblocking(true).ok()?;

        let deadline = Instant::now() + DATA_WAIT;

        while Instant::now() < deadline && !self.shared.stopping.load(Ordering::Acquire) {
            match listener.accept() {
                Ok((stream, _)) => {
                    stream.set_nonblocking(false).ok()?;

                    return Some(stream);
                }
                Err(_) => thread::sleep(Duration::from_millis(5)),
            }
        }

        None
    }

    /// Waits until the client has closed its side of `data`, at most [`CLOSE_WAIT`].
    fn await_close(&self, data: &TcpStream) {
        if data.set_nonblocking(true).is_err() {
            return;
        }

        let deadline = Instant::now() + CLOSE_WAIT;
        let mut byte = [0u8; 1];

        while Instant::now() < deadline && !self.shared.stopping.load(Ordering::Acquire) {
            if closed_by_client(data, &mut byte) {
                return;
            }

            thread::sleep(Duration::from_millis(10));
        }
    }

    /// Writes the payload; whether it was all sent (not when the client hung up, the server stopped, or the script stalls).
    fn send(&self, data: &TcpStream, payload: &Payload) -> bool {
        let mut sent = 0u64;

        match payload {
            Payload::Bytes(bytes) => bytes.chunks(CHUNK).all(|piece| self.push(data, piece, &mut sent)),
            Payload::Repeat { line, times } => {
                if line.is_empty() {
                    return true;
                }

                // A block of many lines: fewer writes.
                let block: Vec<u8> = line.repeat((CHUNK / line.len()).max(1));
                let mut left = (line.len() as u64).saturating_mul(*times);

                while left > 0 {
                    let piece = &block[..block.len().min(usize::try_from(left).unwrap_or(usize::MAX))];

                    if !self.push(data, piece, &mut sent) {
                        return false;
                    }

                    left -= piece.len() as u64;
                }

                true
            }
        }
    }

    /// Writes one piece, or the part of it that the script lets through before it stalls; whether to go on.
    fn push(&self, mut data: &TcpStream, piece: &[u8], sent: &mut u64) -> bool {
        if self.shared.stopping.load(Ordering::Acquire) {
            return false;
        }

        let allowed = self
            .script
            .stall_after
            .map_or(piece.len() as u64, |limit| limit.saturating_sub(*sent));
        let stalls = allowed < piece.len() as u64;
        let part = &piece[..usize::try_from(allowed).unwrap_or(usize::MAX).min(piece.len())];

        if data.write_all(part).is_err() {
            return false;
        }

        *sent += part.len() as u64;

        if stalls {
            self.stall(data);
        }

        !stalls
    }

    /// Holds the data connection open and silent until the client closes it or the server stops.
    pub(super) fn stall(&self, data: &TcpStream) {
        if data.set_nonblocking(true).is_err() {
            return;
        }

        let mut byte = [0u8; 1];

        while !self.shared.stopping.load(Ordering::Acquire) {
            if closed_by_client(data, &mut byte) {
                return;
            }

            thread::sleep(Duration::from_millis(20));
        }
    }
}

/// Whether the client has closed `data` (which does not block): it says the end, or the connection failed (on Windows a
/// connection the client closed with bytes unread is reset, and a look at it fails instead of ending).
fn closed_by_client(data: &TcpStream, byte: &mut [u8; 1]) -> bool {
    match data.peek(byte) {
        Ok(count) => count == 0,
        Err(error) => !matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted),
    }
}
