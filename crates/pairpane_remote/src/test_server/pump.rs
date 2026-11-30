//! What stands between a client's SFTP channel and the service of the test server: it reads the channel as fast as the
//! client sends, the way OpenSSH's `sftp-server` takes requests off its input while it works on one. The service of
//! `russh_sftp` answers one request at a time and reads the next only when it is done, so without this the tests
//! could not see how many writes a client has on their way ([`Counts::max_writes_in_flight`]).

use std::sync::Arc;
use std::sync::atomic::Ordering;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, duplex, split};

use super::Counts;

/// The type of `SSH_FXP_WRITE`.
const WRITE: u8 = 6;

/// How much the service may be behind before the pump waits for it: more than a client sends ahead.
const BEHIND: usize = 8 * 1024 * 1024;

/// A stream for the service, fed from `stream` (and answering into it) by tasks that never wait for the service to be done
/// with a request.
pub(super) fn ahead<S>(stream: S, counts: Arc<Counts>) -> DuplexStream
where
    S: AsyncRead + AsyncWrite + Send + 'static,
{
    let (service, pump) = duplex(BEHIND);
    let (mut from_client, mut to_client) = split(stream);
    let (mut from_service, mut to_service) = split(pump);

    tokio::spawn(async move {
        let mut frames = Frames::default();
        let mut buf = vec![0; 64 * 1024];

        loop {
            let count = match from_client.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(count) => count,
            };

            frames.feed(&buf[..count], |kind| {
                if kind == WRITE {
                    let now = counts.writes_in_flight.fetch_add(1, Ordering::AcqRel) + 1;

                    counts.max_writes_in_flight.fetch_max(now, Ordering::AcqRel);
                }
            });

            if to_service.write_all(&buf[..count]).await.is_err() {
                break;
            }
        }

        let _ = to_service.shutdown().await;
    });

    tokio::spawn(async move {
        let _ = tokio::io::copy(&mut from_service, &mut to_client).await;
        let _ = to_client.shutdown().await;
    });

    service
}

/// Where in the packets of a stream the bytes are: each is its length (four bytes) and then that many bytes, the first
/// of which is its type.
#[derive(Default)]
struct Frames {
    length: [u8; 4],
    /// Bytes of the length that were seen.
    have: usize,
    /// Bytes of the packet to come.
    left: usize,
    typed: bool,
}

impl Frames {
    /// Follows `bytes`; `on_type` is told the type of each packet at its first byte.
    fn feed(&mut self, mut bytes: &[u8], mut on_type: impl FnMut(u8)) {
        while !bytes.is_empty() {
            if self.have < self.length.len() {
                let take = (self.length.len() - self.have).min(bytes.len());

                self.length[self.have..self.have + take].copy_from_slice(&bytes[..take]);
                self.have += take;
                bytes = &bytes[take..];

                if self.have == self.length.len() {
                    self.left = u32::from_be_bytes(self.length) as usize;
                    self.typed = false;

                    if self.left == 0 {
                        self.have = 0;
                    }
                }

                continue;
            }

            if !self.typed {
                on_type(bytes[0]);
                self.typed = true;
            }

            let take = self.left.min(bytes.len());

            self.left -= take;
            bytes = &bytes[take..];

            if self.left == 0 {
                self.have = 0;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    fn packet(kind: u8, body: usize) -> Vec<u8> {
        let mut bytes = ((body + 1) as u32).to_be_bytes().to_vec();

        bytes.push(kind);
        bytes.extend(std::iter::repeat_n(7, body));

        bytes
    }

    #[test]
    fn each_packet_is_seen_once_however_the_bytes_are_cut() {
        let stream: Vec<u8> = [packet(1, 0), packet(WRITE, 100), packet(WRITE, 3), packet(9, 50)].concat();

        for cut in [1, 2, 3, 5, 7, 64, stream.len()] {
            let mut seen = Vec::new();
            let mut frames = Frames::default();

            for piece in stream.chunks(cut) {
                frames.feed(piece, |kind| seen.push(kind));
            }

            assert_eq!(seen, [1, WRITE, WRITE, 9], "cut every {cut} bytes");
        }
    }
}
