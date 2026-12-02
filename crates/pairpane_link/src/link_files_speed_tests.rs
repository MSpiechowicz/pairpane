//! How fast a file moves between two paired devices over the loopback address. The runs are opt-in (`--ignored`) because
//! they move half a gigabyte each; they exist to measure a change to the transport, the frames or the buffers:
//!
//! `cargo test -p pairpane_link --release files_speed -- --ignored --nocapture`

use std::fs;
use std::io::{Read, Write};
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use pairpane_core::vfs::WriteEnd;

use super::files_tests::{Rig, on_thread, path};

/// The size of the file that is moved.
const SIZE: u64 = 512 << 20;

/// The size of the pieces the caller reads and writes in, as a transfer job does.
const PIECE: usize = 1 << 20;

fn megabytes_per_second(bytes: u64, started: Instant) -> f64 {
    bytes as f64 / (1 << 20) as f64 / started.elapsed().as_secs_f64()
}

/// Makes a file of `SIZE` bytes that does not compress and does not repeat within a piece.
fn make_source(at: &std::path::Path) {
    let mut file = fs::File::create(at).unwrap();
    let mut piece = vec![0u8; PIECE];
    let mut state = 0x9E37_79B9_7F4A_7C15u64;

    for _ in 0..SIZE / PIECE as u64 {
        for word in piece.as_chunks_mut::<8>().0 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            *word = state.to_le_bytes();
        }
        file.write_all(&piece).unwrap();
    }
}

/// Copies the file of the device to a local file, as a job does: read in pieces, written in pieces. Returns MB/s.
async fn download(rig: &Rig, name: &str) -> f64 {
    let site = rig.fs();
    let into = rig.area.path().join(name);

    on_thread(move || {
        let never = AtomicBool::new(false);
        let mut reader = site.open_read(&path("/Photos/big.bin")).unwrap();
        let mut out = fs::File::create(into).unwrap();
        let mut buf = vec![0u8; PIECE];
        let (mut total, started) = (0u64, Instant::now());

        loop {
            match reader.read(&mut buf, &never).unwrap() {
                0 => break,
                count => {
                    out.write_all(&buf[..count]).unwrap();
                    total += count as u64;
                }
            }
        }
        assert_eq!(total, SIZE);

        megabytes_per_second(total, started)
    })
    .await
}

/// Copies the local file to a new file `name` of the device, as a job does. Returns MB/s.
async fn upload(rig: &Rig, name: &str) -> f64 {
    let site = rig.fs();
    let local = rig.area.path().join("local.bin");
    let at = format!("/Photos/{name}");

    let speed = on_thread(move || {
        let never = AtomicBool::new(false);
        let mut source = fs::File::open(local).unwrap();
        let mut writer = site.create_new(&path(&at), 0o600).unwrap();
        let mut buf = vec![0u8; PIECE];
        let (mut total, started) = (0u64, Instant::now());

        loop {
            match source.read(&mut buf).unwrap() {
                0 => break,
                count => {
                    writer.write(&buf[..count], &never).unwrap();
                    total += count as u64;
                }
            }
        }
        let end = WriteEnd {
            mode: 0o600,
            modified_s: None,
            sync: false,
        };
        writer.finish(&end, &never).meta.unwrap();

        megabytes_per_second(total, started)
    })
    .await;

    assert_eq!(fs::metadata(rig.shared.join(name)).unwrap().len(), SIZE);

    speed
}

/// A rig that shares a writable folder holding the file to download and the file to upload (`local.bin`, which the device
/// does not share). A rig of its own for each direction keeps the first copy of one on a connection that has carried
/// nothing, and not on one that the other direction has made what it is.
async fn rig_with_files() -> Rig {
    let rig = Rig::new().await;
    rig.share_writable();
    make_source(&rig.shared.join("big.bin"));
    make_source(&rig.area.path().join("local.bin"));

    rig
}

/// Two copies each way, each way over a connection of its own, as a pane makes them one after the other: the first starts a
/// connection that has carried nothing, the second goes on over one that has.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "a benchmark: run it by name with --ignored"]
async fn files_speed_of_a_copy_from_and_to_a_device() {
    let rig = rig_with_files().await;
    let (up_1, up_2) = (upload(&rig, "up_1.bin").await, upload(&rig, "up_2.bin").await);
    drop(rig);

    let rig = rig_with_files().await;
    let (down_1, down_2) = (download(&rig, "down_1.bin").await, download(&rig, "down_2.bin").await);

    println!(
        "files_speed: from the device {down_1:.0} then {down_2:.0} MB/s, to the device {up_1:.0} then {up_2:.0} MB/s"
    );
}
