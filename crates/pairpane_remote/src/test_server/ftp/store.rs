//! `STOR` on the scripted server ([`Script`](super::script::Script)): takes the data of an upload on the passive data
//! connection (plain FTP only), notes what came ([`WriteLog`](super::script_writes::WriteLog)), and answers with what
//! the script says. The file itself is kept nowhere.

use std::io::{ErrorKind, Read};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::Ordering;
use std::time::Duration;

use super::session::{CHUNK, Session};

/// How long a read of the data connection waits before it looks at whether the server is stopping.
const LOOK: Duration = Duration::from_millis(50);

impl Session<'_> {
    /// `STOR path`: the first reply, the data, the closing reply.
    pub(super) fn store(&mut self, path: &str) {
        let listener = self.data.take();

        // A first reply other than `1xx` ends the command, with no data.
        if !self.replied("STOR", "150 Opening the data connection").starts_with('1') {
            return;
        }

        let Some(data) = listener.and_then(|listener| self.accept(&listener)) else {
            return self.say("425 No data connection");
        };

        self.shared.data_connections.fetch_add(1, Ordering::Relaxed);

        let place = self.shared.writes.begin(path);
        let whole = self.receive(&data, place);

        let _ = data.shutdown(Shutdown::Both);

        if whole {
            let end = self
                .script
                .writes
                .stor_end
                .clone()
                .unwrap_or_else(|| self.script.transfer_end.clone());

            self.end_reply(&end);
        }
    }

    /// Reads the upload to its end (or to where the script stops reading, and then waits for the client to close);
    /// whether it was read whole.
    fn receive(&self, mut data: &TcpStream, place: usize) -> bool {
        let mut buffer = vec![0u8; CHUNK];
        let mut got = 0u64;

        if data.set_read_timeout(Some(LOOK)).is_err() {
            return false;
        }

        while !self.shared.stopping.load(Ordering::Acquire) {
            let want = match self.script.writes.stop_after {
                Some(limit) if got >= limit => {
                    self.stall(data);

                    return false;
                }
                Some(limit) => usize::try_from(limit - got).map_or(CHUNK, |left| left.min(CHUNK)),
                None => CHUNK,
            };

            match data.read(&mut buffer[..want]) {
                Ok(0) => {
                    self.shared.writes.complete(place);

                    return true;
                }
                Ok(count) => {
                    got += count as u64;
                    self.shared.writes.add(place, &buffer[..count]);
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                    ) => {}
                Err(_) => return false,
            }
        }

        false
    }

    /// The size the server says a file has: the script's, else the bytes of the last upload it received whole, else the
    /// length of the file it serves.
    pub(super) fn size_now(&self) -> u64 {
        self.script
            .size
            .or_else(|| self.shared.writes.last_whole())
            .unwrap_or_else(|| self.script.file.len())
    }
}
