//! What the scripted server ([`Script`]) says and does about writes: a `STOR` that is refused or ends in a reply a test
//! chose, a server that stops reading an upload, the bytes it received for each `STOR`, replies that change with the
//! time (a name that is absent before an upload and there after it), and canned answers to the commands that change
//! things (`RNFR`, `RNTO`, `MKD`, `DELE`, `RMD`, `SITE`, `MFMT`), which say yes unless the test says [`reply`](Script::reply)
//! otherwise.
//!
//! ```ignore
//! let server = Script::new()
//!     .reply("MLST", "550 No such file")
//!     .reply_after_store("MLST", "250-Listing\r\n type=file;size=5; a.txt\r\n250 End")
//!     .stor_end("426 Connection closed")
//!     .start();
//! ```

use std::collections::HashMap;
use std::sync::Mutex;

use super::script::{Script, ScriptServer, Shared};

/// How much of an upload's start is kept for a test to look at.
const HEAD: usize = 64 * 1024;

/// One `STOR` as the server received it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Received {
    /// The path as the client wrote it.
    pub path: String,
    /// How many bytes came on the data connection so far.
    pub bytes: u64,
    /// The first 64 KiB of them.
    pub head: Vec<u8>,
    /// Whether the client ended the data (closed its side) and the server read it all.
    pub complete: bool,
}

/// What a test wrote down about writes.
#[derive(Clone, Debug, Default)]
pub(super) struct Writes {
    /// The reply after the data of a `STOR`, in place of the script's `transfer_end`.
    pub(super) stor_end: Option<String>,
    /// The server reads this many bytes of a `STOR` and no more.
    pub(super) stop_after: Option<u64>,
    /// The server reads this many bytes of a `STOR`, says the reply (when it is not empty) and closes the data connection.
    pub(super) cut_after: Option<(u64, String)>,
    /// The replies to a verb in order of asking (the last goes on for every one after it).
    sequences: HashMap<String, Vec<String>>,
    /// The replies to a verb once a `STOR` has been received whole.
    after_store: HashMap<String, String>,
    /// The only names (last parts of a path) that exist: a look at any other is answered `550`.
    only_names: Option<Vec<String>>,
}

impl Writes {
    /// Whether `verb` with `argument` asks about a name that the script says is not there.
    pub(super) fn is_missing(&self, verb: &str, argument: &str) -> bool {
        let name = argument.rsplit('/').next().unwrap_or_default();

        matches!(verb, "SIZE" | "MDTM" | "MLST" | "CWD")
            && !name.is_empty()
            && self
                .only_names
                .as_ref()
                .is_some_and(|names| !names.iter().any(|known| known == name))
    }
}

/// What the server saw of writes.
#[derive(Default)]
pub(super) struct WriteLog {
    stored: Mutex<Vec<Received>>,
    asked: Mutex<HashMap<String, usize>>,
}

impl WriteLog {
    /// A new upload begins; its place in the log.
    pub(super) fn begin(&self, path: &str) -> usize {
        let mut stored = self.stored.lock().expect("stored");

        stored.push(Received {
            path: path.to_owned(),
            bytes: 0,
            head: Vec::new(),
            complete: false,
        });

        stored.len() - 1
    }

    pub(super) fn add(&self, place: usize, piece: &[u8]) {
        let mut stored = self.stored.lock().expect("stored");
        let entry = &mut stored[place];
        let room = HEAD.saturating_sub(entry.head.len()).min(piece.len());

        entry.head.extend_from_slice(&piece[..room]);
        entry.bytes += piece.len() as u64;
    }

    pub(super) fn complete(&self, place: usize) {
        self.stored.lock().expect("stored")[place].complete = true;
    }

    /// The bytes of the last upload that was received whole.
    pub(super) fn last_whole(&self) -> Option<u64> {
        let stored = self.stored.lock().expect("stored");

        stored
            .iter()
            .rev()
            .find(|entry| entry.complete)
            .map(|entry| entry.bytes)
    }

    fn any_whole(&self) -> bool {
        self.stored.lock().expect("stored").iter().any(|entry| entry.complete)
    }

    /// How many times `verb` was asked before this time (and counts this one).
    fn ask(&self, verb: &str) -> usize {
        let mut asked = self.asked.lock().expect("asked");
        let count = asked.entry(verb.to_owned()).or_insert(0);

        *count += 1;

        *count - 1
    }
}

impl Script {
    /// The first reply to `STOR` (`150 …` takes the data; `550 …`, `452 …`, `552 …` or any other that does not begin with
    /// `1` ends the command with no data).
    pub fn stor_reply(self, text: &str) -> Self {
        self.reply("STOR", text)
    }

    /// The reply after the data of a `STOR` (`426 …`, `451 …`), in place of [`transfer_end`](Self::transfer_end).
    pub fn stor_end(mut self, line: &str) -> Self {
        self.writes.stor_end = Some(line.to_owned());

        self
    }

    /// Reads the first `bytes` of the data of a `STOR`, then reads nothing more and keeps the connection open and
    /// silent until the client closes it or the server stops: a server that stops reading, so that the client's writes
    /// fill the buffers and wait.
    pub fn stop_reading_after(mut self, bytes: u64) -> Self {
        self.writes.stop_after = Some(bytes);

        self
    }

    /// Reads the first `bytes` of the data of a `STOR`, then says `reply` on the control connection (`552 …`; nothing when it
    /// is empty) and closes the data connection with the rest unread: a server that runs out of room in the middle of an
    /// upload, so that the client's writes fail with a reset.
    pub fn stor_cut_after(mut self, bytes: u64, reply: &str) -> Self {
        self.writes.cut_after = Some((bytes, reply.to_owned()));

        self
    }

    /// The replies to the command `verb` in the order it is asked, over all connections (the first reply to the first
    /// ask…); the last one goes on for every ask after the list. Wins over [`reply`](Self::reply).
    pub fn reply_sequence(mut self, verb: &str, replies: &[&str]) -> Self {
        self.writes.sequences.insert(
            verb.to_ascii_uppercase(),
            replies.iter().map(|reply| (*reply).to_owned()).collect(),
        );

        self
    }

    /// The reply to `verb` once a `STOR` has been received whole (the data ended), in place of what it said before: a
    /// name that is absent until it is uploaded. Wins over [`reply`](Self::reply), not over [`reply_sequence`](Self::reply_sequence).
    pub fn reply_after_store(mut self, verb: &str, text: &str) -> Self {
        self.writes
            .after_store
            .insert(verb.to_ascii_uppercase(), text.to_owned());

        self
    }

    /// Says that the names below are the only ones that exist: `SIZE`, `MDTM`, `MLST` and `CWD` of any other name (the last part
    /// of a path; the root has none) are answered `550`, whatever the script says of them. For a server whose answers
    /// are the same for every name, in a test whose client makes up names (the probe of a job).
    pub fn only_names(mut self, names: &[&str]) -> Self {
        self.writes.only_names = Some(names.iter().map(|name| (*name).to_owned()).collect());

        self
    }

    /// Lists one more feature in the answer to `FEAT` (`MFMT`).
    pub fn with_feature(mut self, feature: &str) -> Self {
        self.features.push(feature.to_owned());

        self
    }

    /// The reply the script chose for `verb` now, if it did.
    pub(super) fn answer(&self, verb: &str, shared: &Shared) -> Option<String> {
        if let Some(replies) = self.writes.sequences.get(verb) {
            let place = shared.writes.ask(verb).min(replies.len().saturating_sub(1));

            return replies.get(place).cloned();
        }

        if let (Some(text), true) = (self.writes.after_store.get(verb), shared.writes.any_whole()) {
            return Some(text.clone());
        }

        self.replies.get(verb).cloned()
    }
}

impl ScriptServer {
    /// Every `STOR` received so far, over all connections, in order; an upload that goes on shows what came until now.
    pub fn stored(&self) -> Vec<Received> {
        self.shared.writes.stored.lock().expect("stored").clone()
    }
}

/// The reply to a command that changes something, when the script has none: success.
pub(super) fn success(verb: &str, argument: &str) -> String {
    match verb {
        "RNFR" => "350 Ready for RNTO".to_owned(),
        "MKD" => format!("257 \"{}\" created", argument.replace('"', "\"\"")),
        "MFMT" => format!(
            "213 Modify=20240102030405; {}",
            argument.split_once(' ').map_or("", |(_, path)| path)
        ),
        "SITE" => "200 Done".to_owned(),
        _ => "250 Done".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpStream;
    use std::time::Duration;

    use super::super::HOST;
    use super::super::probe::connect;
    use super::*;

    fn send(control: &mut BufReader<TcpStream>, command: &str) {
        control
            .get_mut()
            .write_all(format!("{command}\r\n").as_bytes())
            .expect("sent");
    }

    /// The reply lines to `command`, up to and with the last.
    fn ask(control: &mut BufReader<TcpStream>, command: &str) -> String {
        send(control, command);

        let mut text = String::new();

        loop {
            let mut line = String::new();

            assert_ne!(control.read_line(&mut line).expect("a reply"), 0, "hung up: {text}");
            text.push_str(&line);

            if line.len() >= 4 && line.as_bytes()[3] == b' ' {
                return text.trim_end().to_owned();
            }
        }
    }

    fn start(script: Script) -> (ScriptServer, BufReader<TcpStream>) {
        let server = script.start();
        let mut control = connect(server.port());

        control.read_line(&mut String::new()).expect("the greeting");

        (server, control)
    }

    /// Opens the data connection of an `EPSV`.
    fn data(control: &mut BufReader<TcpStream>) -> TcpStream {
        let reply = ask(control, "EPSV");
        let port: u16 = reply
            .split("|||")
            .nth(1)
            .and_then(|rest| rest.split('|').next())
            .and_then(|port| port.parse().ok())
            .expect("a port");

        TcpStream::connect((HOST, port)).expect("data connection")
    }

    #[test]
    fn takes_an_upload_and_logs_it() {
        let (server, mut control) = start(Script::new());
        let mut upload = data(&mut control);

        assert!(ask(&mut control, "STOR /new dir/a.txt").starts_with("150 "));
        upload.write_all(b"hello ").expect("sent");
        upload.write_all(b"world").expect("sent");
        upload.shutdown(std::net::Shutdown::Write).expect("shut");

        let mut reply = String::new();

        control.read_line(&mut reply).expect("a reply");

        assert!(reply.starts_with("226 "), "{reply}");
        assert_eq!(
            server.stored(),
            [Received {
                path: "/new dir/a.txt".to_owned(),
                bytes: 11,
                head: b"hello world".to_vec(),
                complete: true,
            }]
        );
        // What was stored is what the server then says it has.
        assert_eq!(ask(&mut control, "SIZE /new dir/a.txt"), "213 11");
        assert!(ask(&mut control, "MLST /new dir/a.txt").contains("size=11;"));
    }

    #[test]
    fn refuses_a_store_and_ends_it_with_the_reply_it_was_given() {
        for text in ["550 No way", "452 No room", "552 Too much"] {
            let (server, mut control) = start(Script::new().stor_reply(text));
            let _data = data(&mut control);

            assert_eq!(ask(&mut control, "STOR /a"), text);
            assert!(server.stored().is_empty());
        }

        let (server, mut control) = start(Script::new().stor_end("426 Cut short"));
        let mut upload = data(&mut control);

        assert!(ask(&mut control, "STOR /a").starts_with("150 "));
        upload.write_all(b"x").expect("sent");
        drop(upload);

        let mut reply = String::new();

        control.read_line(&mut reply).expect("a reply");

        assert_eq!(reply.trim_end(), "426 Cut short");
        assert_eq!(server.stored()[0].bytes, 1);
    }

    #[test]
    fn stops_reading_and_holds_the_connection_open() {
        let (server, mut control) = start(Script::new().stop_reading_after(10));
        let mut upload = data(&mut control);

        assert!(ask(&mut control, "STOR /a").starts_with("150 "));
        upload.set_nonblocking(true).expect("non-blocking");

        // The server takes ten bytes; the rest piles up until the buffers are full and the write has to wait.
        let block = [7u8; 64 * 1024];
        let mut sent = 0usize;

        while sent < 256 * 1024 * 1024 {
            match upload.write(&block) {
                Ok(count) => sent += count,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(error) => panic!("{error}"),
            }
        }

        assert!(sent < 256 * 1024 * 1024, "the writes never had to wait");

        std::thread::sleep(Duration::from_millis(200));

        let stored = server.stored();

        assert_eq!((stored[0].bytes, stored[0].complete), (10, false));

        // No closing reply, though the client has said it is done.
        control
            .get_ref()
            .set_read_timeout(Some(Duration::from_millis(300)))
            .expect("timeout");

        let mut byte = [0u8; 1];

        assert!(control.read(&mut byte).is_err());
    }

    #[test]
    fn cuts_the_data_connection_after_the_bytes_it_was_told_to_read_and_says_why() {
        let (server, mut control) = start(Script::new().stor_cut_after(10, "552 Over the limit"));
        let mut upload = data(&mut control);

        assert!(ask(&mut control, "STOR /a").starts_with("150 "));
        upload.write_all(&[7u8; 10]).expect("sent");

        let mut reply = String::new();

        control.read_line(&mut reply).expect("a reply");

        assert_eq!(reply.trim_end(), "552 Over the limit");

        let stored = server.stored();

        assert_eq!((stored[0].bytes, stored[0].complete), (10, false));

        // The data connection is closed: what the client reads is the end of it.
        upload.set_read_timeout(Some(Duration::from_secs(5))).expect("timeout");

        let mut byte = [0u8; 1];

        assert!(matches!(upload.read(&mut byte), Ok(0) | Err(_)));
    }

    #[test]
    fn replies_change_in_order_and_after_a_store() {
        let (server, mut control) = start(
            Script::new()
                .reply_sequence("MLST", &["550 First", "250 Second"])
                .reply("SIZE", "550 Absent")
                .reply_after_store("SIZE", "213 5")
                .with_feature("MFMT"),
        );

        assert_eq!(ask(&mut control, "MLST /a"), "550 First");
        assert_eq!(ask(&mut control, "MLST /a"), "250 Second");
        assert_eq!(ask(&mut control, "MLST /a"), "250 Second");
        assert!(ask(&mut control, "FEAT").contains(" MFMT"));
        assert_eq!(ask(&mut control, "SIZE /a"), "550 Absent");

        let mut upload = data(&mut control);

        assert!(ask(&mut control, "STOR /a").starts_with("150 "));
        upload.write_all(b"12345").expect("sent");
        drop(upload);

        // The reply that closes the store comes first, and then what the script says after one.
        let mut closing = String::new();

        control.read_line(&mut closing).expect("a reply");

        assert!(closing.starts_with("226 "));
        assert_eq!(ask(&mut control, "SIZE /a"), "213 5");
        assert_eq!(server.stored().len(), 1);
    }

    #[test]
    fn answers_changes_with_success_unless_told_otherwise() {
        let (_server, mut control) = start(
            Script::new()
                .reply("MKD", "550 Exists")
                .reply("SITE", "502 No such site command"),
        );

        assert_eq!(ask(&mut control, "RNFR /a"), "350 Ready for RNTO");
        assert_eq!(ask(&mut control, "RNTO /b"), "250 Done");
        assert_eq!(ask(&mut control, "MKD /d"), "550 Exists");
        assert_eq!(ask(&mut control, "DELE /a"), "250 Done");
        assert_eq!(ask(&mut control, "RMD /d"), "250 Done");
        assert_eq!(ask(&mut control, "SITE CHMOD 600 /a"), "502 No such site command");
        assert_eq!(
            ask(&mut control, "MFMT 20240102030405 /a"),
            "213 Modify=20240102030405; /a"
        );
        assert_eq!(success("MKD", "a\"b"), "257 \"a\"\"b\" created");
    }
}
