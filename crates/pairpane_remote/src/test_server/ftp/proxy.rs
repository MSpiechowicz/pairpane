//! A TCP proxy in front of the FTP server's control port, to lose a connection on purpose.

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use super::HOST;

/// Passes control connections on to the server at `upstream_port`, and hangs up on all of them when told.
///
/// Only the control connection goes through it. The server's answer to `PASV` and `EPSV` names the server's own data
/// port, so a client that follows it (the FTP client does, with the proxy's host) opens the data connection straight to
/// the server: [`drop_connections`](Self::drop_connections) does not end a transfer that is already on its way, and the
/// next command on the control connection is what fails. Dropping the proxy stops it, and ends its connections too.
pub struct FtpProxy {
    port: u16,
    sockets: Arc<Mutex<Vec<TcpStream>>>,
    connections: Arc<AtomicUsize>,
    /// Connections that are still open (the client has not hung up, and the proxy did not).
    live: Arc<AtomicUsize>,
    stopping: Arc<AtomicBool>,
    /// While set, what the server says on a control connection is held back (not passed on to the client).
    holding: Arc<AtomicBool>,
}

impl FtpProxy {
    pub fn start(upstream_port: u16) -> Self {
        let listener = TcpListener::bind((HOST, 0)).expect("a port");
        let port = listener.local_addr().expect("an address").port();
        let sockets = Arc::new(Mutex::new(Vec::new()));
        let connections = Arc::new(AtomicUsize::new(0));
        let live = Arc::new(AtomicUsize::new(0));
        let stopping = Arc::new(AtomicBool::new(false));
        let holding = Arc::new(AtomicBool::new(false));
        let (kept, counted, stop) = (Arc::clone(&sockets), Arc::clone(&connections), Arc::clone(&stopping));
        let open = Arc::clone(&live);
        let hold = (Arc::clone(&holding), Arc::clone(&stopping));

        thread::spawn(move || {
            for client in listener.incoming() {
                if stop.load(Ordering::Acquire) {
                    return;
                }

                let Ok(client) = client else { continue };
                let Ok(upstream) = TcpStream::connect((HOST, upstream_port)) else {
                    continue;
                };

                counted.fetch_add(1, Ordering::Relaxed);

                let (Ok(client_copy), Ok(upstream_copy)) = (client.try_clone(), upstream.try_clone()) else {
                    continue;
                };

                kept.lock().expect("sockets").extend([client_copy, upstream_copy]);

                open.fetch_add(1, Ordering::AcqRel);
                pass(client.try_clone(), upstream.try_clone(), Some(Arc::clone(&open)), None);
                pass(upstream.try_clone(), client.try_clone(), None, Some(hold.clone()));
            }
        });

        Self {
            port,
            sockets,
            connections,
            live,
            stopping,
            holding,
        }
    }

    /// The port to connect to instead of the server's.
    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn host(&self) -> &'static str {
        HOST
    }

    /// Connections the proxy passed on so far.
    pub fn connections(&self) -> usize {
        self.connections.load(Ordering::Relaxed)
    }

    /// Connections that are open now: the client has not closed them, and neither has the proxy.
    pub fn open_connections(&self) -> usize {
        self.live.load(Ordering::Acquire)
    }

    /// Holds back what the server says on the control connections from now on (`true`), or passes it on again (`false`): a
    /// reply that does not come, which a test then makes a lost connection of with [`drop_connections`](Self::drop_connections).
    pub fn hold_replies(&self, hold: bool) {
        self.holding.store(hold, Ordering::Release);
    }

    /// Hangs up on every connection, at once and without a goodbye, on both sides; the proxy goes on taking new ones.
    pub fn drop_connections(&self) {
        for socket in self.sockets.lock().expect("sockets").drain(..) {
            let _ = socket.shutdown(Shutdown::Both);
        }
    }
}

impl Drop for FtpProxy {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::Release);
        self.drop_connections();

        // Wakes the thread that waits for a connection, so that it sees the flag and ends.
        let _ = TcpStream::connect((HOST, self.port));
    }
}

/// Copies from one socket to the other until either ends, then ends both. `live` is the count of open connections, which
/// the end of this direction takes one from. `hold` is the flag that holds what is read back while it is set (and the flag
/// that the proxy is stopping, which ends the holding).
fn pass(
    from: std::io::Result<TcpStream>,
    to: std::io::Result<TcpStream>,
    live: Option<Arc<AtomicUsize>>,
    hold: Option<(Arc<AtomicBool>, Arc<AtomicBool>)>,
) {
    let (Ok(mut from), Ok(mut to)) = (from, to) else {
        if let Some(live) = live {
            live.fetch_sub(1, Ordering::AcqRel);
        }

        return;
    };

    thread::spawn(move || {
        let mut buffer = [0u8; 8192];

        while let Ok(read) = from.read(&mut buffer) {
            if let Some((holding, stopping)) = &hold {
                while holding.load(Ordering::Acquire) && !stopping.load(Ordering::Acquire) {
                    thread::sleep(Duration::from_millis(5));
                }
            }

            if read == 0 || to.write_all(&buffer[..read]).is_err() {
                break;
            }
        }

        let _ = from.shutdown(Shutdown::Both);
        let _ = to.shutdown(Shutdown::Both);

        if let Some(live) = live {
            live.fetch_sub(1, Ordering::AcqRel);
        }
    });
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader};

    use super::super::{FtpSettings, FtpTestServer, Tls};
    use super::*;

    #[test]
    fn passes_the_greeting_and_hangs_up_on_request() {
        let server = FtpTestServer::start(FtpSettings {
            tls: Tls::Off,
            ..FtpSettings::default()
        });
        let proxy = server.proxy();
        let stream = TcpStream::connect((HOST, proxy.port())).expect("connected");

        stream.set_read_timeout(Some(Duration::from_secs(10))).expect("timeout");

        let mut control = BufReader::new(stream);
        let mut line = String::new();

        control.read_line(&mut line).expect("a greeting");

        assert!(line.starts_with("220"), "{line}");
        assert_eq!(proxy.connections(), 1);

        proxy.drop_connections();
        line.clear();

        assert!(matches!(control.read_line(&mut line), Ok(0) | Err(_)), "{line}");
    }
}
