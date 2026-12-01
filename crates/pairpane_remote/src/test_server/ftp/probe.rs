//! What the tests of the FTP servers share: a control connection to one, and the wait for it to stop.

use std::io::BufReader;
use std::net::TcpStream;
use std::time::{Duration, Instant};

use super::HOST;

/// A control connection to the server at `port`, with a limit on how long a read waits.
pub(super) fn connect(port: u16) -> BufReader<TcpStream> {
    let stream = TcpStream::connect((HOST, port)).expect("connected");

    stream.set_read_timeout(Some(Duration::from_secs(10))).expect("timeout");

    BufReader::new(stream)
}

/// Waits until the server at `port` no longer accepts connections; fails when it still does after ten seconds.
pub(super) fn wait_until_stopped(port: u16) {
    let deadline = Instant::now() + Duration::from_secs(10);

    while TcpStream::connect((HOST, port)).is_ok() {
        assert!(Instant::now() < deadline, "the server still accepts");
        std::thread::sleep(Duration::from_millis(20));
    }
}
