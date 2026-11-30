//! The SFTP service of a real OpenSSH `sftp-server` (`Settings::sftp_server`): a program that is started for the
//! channel, with the channel piped to its input and output, as `sshd` does for the `sftp` subsystem.
//!
//! It is not chrooted: the program starts in `root` (`-d`, which is what `realpath(".")` answers) and takes any path of the
//! machine. The tests that use it name their paths from the root and look only below it. Nothing but tests starts it.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, split};
use tokio::sync::mpsc::channel;

/// Bytes read from the program (or the client) at a time.
const PIECE: usize = 32 * 1024;

/// Pieces held between a thread and the task that talks to it.
const QUEUED: usize = 16;

/// The program, killed and waited for when this is dropped: the channel is over, or the server is stopped.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Runs `program -d root` until the client ends the channel or the program ends, with `stream` as its input and output.
pub(super) async fn serve<S>(program: PathBuf, root: PathBuf, stream: S)
where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    let started = Command::new(&program)
        .arg("-d")
        .arg(&root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut child) = started else {
        return;
    };
    let (Some(mut input), Some(mut output)) = (child.stdin.take(), child.stdout.take()) else {
        return;
    };
    let _running = Running(child);
    let (mut from_client, mut to_client) = split(stream);
    let (to_program, mut for_program) = channel::<Vec<u8>>(QUEUED);
    let (from_program, mut for_client) = channel::<Vec<u8>>(QUEUED);

    // The pipes block: a thread each. Each ends when its pipe or its queue does (the input is closed when the client's
    // side of the queue is dropped, which the program takes as the end).
    std::thread::spawn(move || {
        while let Some(piece) = for_program.blocking_recv() {
            if input.write_all(&piece).and_then(|()| input.flush()).is_err() {
                break;
            }
        }
    });
    std::thread::spawn(move || {
        let mut buffer = vec![0; PIECE];

        while let Ok(count) = output.read(&mut buffer) {
            if count == 0 || from_program.blocking_send(buffer[..count].to_vec()).is_err() {
                break;
            }
        }
    });

    tokio::spawn(async move {
        let mut buffer = vec![0; PIECE];

        while let Ok(count) = from_client.read(&mut buffer).await {
            if count == 0 || to_program.send(buffer[..count].to_vec()).await.is_err() {
                break;
            }
        }
    });

    while let Some(piece) = for_client.recv().await {
        if to_client.write_all(&piece).await.is_err() {
            break;
        }
    }

    let _ = to_client.shutdown().await;
}
