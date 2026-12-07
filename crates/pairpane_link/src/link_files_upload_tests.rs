//! Making a file on a paired device: what lands, and every way an upload can end without a file being left.

use std::fs;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use pairpane_core::model::{ShareAccess, SharingChange};
use pairpane_core::vfs::{RemoteWriter, WriteEnd};
use pretty_assertions::assert_eq;

use super::files_tests::{Rig, on_thread, path};
use super::files_write_tests::{end, said, upload, with};

pub(super) fn content(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8).collect()
}

/// How long a wait gives the device: as long as its own wait for a disk that hangs (`files::serve::WRITE_STALL`), so a slow
/// runner (Windows CI, a busy Linux runner) is not mistaken for a file that stays.
const PATIENCE: Duration = Duration::from_secs(60);

/// Waits until `at` is gone (the device removes it when it has seen the upload end).
pub(super) async fn gone(at: &Path) {
    let started = Instant::now();

    while at.exists() {
        assert!(started.elapsed() < PATIENCE, "{at:?} is still there");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

pub(super) async fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let started = Instant::now();

    while !done() {
        assert!(started.elapsed() < PATIENCE, "{what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

pub(super) fn names_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();

    names
}

#[tokio::test(flavor = "multi_thread")]
async fn an_upload_lands_with_its_bytes_its_permissions_and_its_time_wherever_a_device_may_write() {
    let rig = Rig::new().await;
    rig.share_writable();
    let site = rig.fs();
    // Odd sizes: no frame ends where a write does, and the last is short.
    let bytes = content(3 * 262_144 + 12_345);
    let places = [
        (ShareAccess::Folders, "/Photos", rig.shared.clone()),
        (ShareAccess::Folders, "/Inbox", rig.inbox.clone()),
        (ShareAccess::Full, "/Home", rig.home.clone()),
    ];

    for (access, root, folder) in places {
        rig.set_access(access);
        let (at, data) = (format!("{root}/big.bin"), bytes.clone());
        let written = with(&site, move |site| {
            let never = AtomicBool::new(false);
            let mut writer = site.create_new(&path(&at), 0o600).unwrap();
            writer.write(&data[..1], &never).unwrap();
            writer.write(&[], &never).unwrap();
            writer.write(&data[1..], &never).unwrap();

            writer.finish(
                &WriteEnd {
                    mode: 0o640,
                    modified_s: Some(1_600_000_000),
                    sync: true,
                },
                &never,
            )
        })
        .await;

        let meta = written.meta.unwrap();
        assert_eq!(meta.size, bytes.len() as u64, "{root}");
        assert!(written.meta_set.is_ok() && written.synced, "{root}");
        assert_eq!(fs::read(folder.join("big.bin")).unwrap(), bytes, "{root}");
        #[cfg(unix)]
        {
            assert_eq!(
                super::files_write_tests::mode_of(&folder.join("big.bin")),
                0o640,
                "{root}"
            );
            assert_eq!(meta.mode.map(|mode| mode & 0o777), Some(0o640), "{root}");
        }
        let modified = fs::metadata(folder.join("big.bin")).unwrap().modified().unwrap();
        assert_eq!(
            modified,
            std::time::UNIX_EPOCH + Duration::from_secs(1_600_000_000),
            "{root}"
        );
        assert_eq!(meta.modified_ms, Some(1_600_000_000_000), "{root}");
        // Nothing is left beside the file: no temporary name, no probe.
        assert_eq!(
            names_in(&folder).iter().filter(|name| name.contains("big")).count(),
            1,
            "{root}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_empty_file_and_frames_that_are_full_are_whole() {
    let rig = Rig::new().await;
    rig.share_writable();
    let site = rig.fs();

    let sizes = [0usize, 1, 262_144, 262_145, 2 * 262_144];
    for size in sizes {
        let (data, at) = (content(size), format!("/Photos/f{size}"));
        let written = with(&site, move |site| upload(site, &at, &data, end(0o600, None)).unwrap()).await;

        assert_eq!(written.meta.unwrap().size, size as u64);
        assert_eq!(fs::read(rig.shared.join(format!("f{size}"))).unwrap(), content(size));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_name_that_is_taken_is_not_written_over() {
    let rig = Rig::new().await;
    fs::write(rig.shared.join("a.txt"), b"mine").unwrap();
    rig.share_writable();
    let site = rig.fs();

    let error = with(&site, |site| {
        site.create_new(&path("/Photos/a.txt"), 0o600).err().unwrap()
    })
    .await;

    assert_eq!(
        said(&error),
        (
            io::ErrorKind::AlreadyExists,
            "something with that name is already on the device".to_owned()
        )
    );
    assert_eq!(fs::read(rig.shared.join("a.txt")).unwrap(), b"mine");
}

#[tokio::test(flavor = "multi_thread")]
async fn several_uploads_at_once_all_arrive() {
    let rig = Rig::new().await;
    rig.share_writable();
    let site = rig.fs();

    let jobs: Vec<_> = (0..6usize)
        .map(|index| {
            let site = Arc::clone(&site);
            let data = content(700_000 + index * 1_000);

            tokio::task::spawn_blocking(move || {
                let at = format!("/Photos/many{index}");

                (
                    index,
                    upload(&*site, &at, &data, end(0o600, None)).unwrap().meta.unwrap().size,
                )
            })
        })
        .collect();

    for job in jobs {
        let (index, size) = job.await.unwrap();

        assert_eq!(size, 700_000 + index as u64 * 1_000);
        assert_eq!(
            fs::read(rig.shared.join(format!("many{index}"))).unwrap(),
            content(700_000 + index * 1_000)
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_writer_that_is_dropped_before_it_is_finished_leaves_no_file() {
    let rig = Rig::new().await;
    rig.share_writable();
    let site = rig.fs();

    let kept_open = with(&site, |site| {
        let never = AtomicBool::new(false);
        let mut writer = site.create_new(&path("/Photos/half.bin"), 0o600).unwrap();
        writer.write(&content(900_000), &never).unwrap();

        writer
    })
    .await;
    wait_until("the file is made", || rig.shared.join("half.bin").exists()).await;

    drop(kept_open);

    gone(&rig.shared.join("half.bin")).await;
    assert_eq!(names_in(&rig.shared), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_ends_a_write_and_the_dropped_writer_leaves_no_file() {
    let rig = Rig::new().await;
    rig.share_writable();
    let site = rig.fs();

    let (interrupted, finished, writer) = with(&site, |site| {
        let mut writer = site.create_new(&path("/Photos/cancel.bin"), 0o600).unwrap();
        writer.write(&content(300_000), &AtomicBool::new(false)).unwrap();

        let cancelled = AtomicBool::new(true);
        let interrupted = writer.write(&content(10), &cancelled).unwrap_err().kind();
        let finished = writer.finish(&end(0o600, None), &cancelled);

        (interrupted, finished, writer)
    })
    .await;
    drop(writer);

    assert_eq!(interrupted, io::ErrorKind::Interrupted);
    assert_eq!(finished.meta.unwrap_err().kind(), io::ErrorKind::Interrupted);
    gone(&rig.shared.join("cancel.bin")).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_that_is_lost_in_the_middle_leaves_no_file_and_the_writer_says_so() {
    let rig = Rig::new().await;
    rig.share_writable();
    let site = rig.fs();

    let mut writer = with(&site, |site| {
        let mut writer = site.create_new(&path("/Photos/lost.bin"), 0o600).unwrap();
        writer.write(&content(600_000), &AtomicBool::new(false)).unwrap();

        writer
    })
    .await;
    wait_until("the file is made", || rig.shared.join("lost.bin").exists()).await;

    rig.site.close();

    gone(&rig.shared.join("lost.bin")).await;
    let error = on_thread(move || {
        let never = AtomicBool::new(false);
        let mut result = Ok(());

        // The failure is told by a later call: how many it takes depends on what was buffered.
        for _ in 0..100 {
            result = writer.write(&content(262_144), &never);
            if result.is_err() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }

        result
            .err()
            .or_else(|| writer.finish(&end(0o600, None), &never).meta.err())
    })
    .await;
    assert!(error.is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_upload_that_sends_nothing_for_too_long_is_given_up_and_removed() {
    let rig = Rig::new().await;
    rig.share_writable();
    rig.owner.link.ctx.hooks.upload_stall_ms.store(300, Ordering::Relaxed);
    // An upload that can be taken up again is parked by this (see the resume tests): the device has only `create`.
    rig.owner.link.ctx.hooks.no_resume.store(true, Ordering::Relaxed);
    let site = rig.fs();

    let mut writer = with(&site, |site| {
        let mut writer = site.create_new(&path("/Photos/slow.bin"), 0o600).unwrap();
        writer.write(&content(262_144), &AtomicBool::new(false)).unwrap();

        writer
    })
    .await;

    gone(&rig.shared.join("slow.bin")).await;
    let finished = on_thread(move || {
        let never = AtomicBool::new(false);
        // Whatever was held back is sent first; the device has given the upload up by now.
        let _ = writer.write(&content(10), &never);

        writer.finish(&end(0o600, None), &never)
    })
    .await;

    assert!(finished.meta.is_err());
    assert_eq!(names_in(&rig.shared), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_disk_with_too_little_space_refuses_the_file_and_stops_one_that_is_under_way() {
    let rig = Rig::new().await;
    rig.share_writable();
    let hooks = &rig.owner.link.ctx.hooks;
    let site = rig.fs();

    // The disk is as full as the floor says: refused when the file would be made.
    hooks.free_space.store(1, Ordering::Relaxed);
    let refused = with(&site, |site| {
        site.create_new(&path("/Photos/none.bin"), 0o600).err().unwrap()
    })
    .await;
    assert_eq!(
        said(&refused),
        (io::ErrorKind::StorageFull, "the device is out of space".to_owned())
    );
    assert_eq!(names_in(&rig.shared), Vec::<String>::new());

    // Room at the start, and none after: it is looked at again as the bytes come, and the file goes.
    hooks.free_space.store(u64::MAX, Ordering::Relaxed);
    let mut writer = with(&site, |site| {
        site.create_new(&path("/Photos/fills.bin"), 0o600).unwrap()
    })
    .await;
    hooks.free_space.store(1, Ordering::Relaxed);

    let error = on_thread(move || {
        let never = AtomicBool::new(false);
        let piece = vec![7u8; 1 << 20];

        for _ in 0..200 {
            if let Err(error) = writer.write(&piece, &never) {
                return Some(error);
            }
        }

        writer.finish(&end(0o600, None), &never).meta.err()
    })
    .await
    .unwrap();

    assert_eq!(
        said(&error),
        (io::ErrorKind::StorageFull, "the device is out of space".to_owned())
    );
    assert_eq!(names_in(&rig.shared), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_made_on_a_device_is_read_back_whole() {
    let rig = Rig::new().await;
    rig.share_writable();
    let site = rig.fs();
    let bytes = content(1_000_003);

    let data = bytes.clone();
    let back = with(&site, move |site| {
        upload(site, "/Photos/round.bin", &data, end(0o644, None))
            .unwrap()
            .meta
            .unwrap();
        let mut reader = site.open_read(&path("/Photos/round.bin")).unwrap();

        super::files_tests::read_all(&mut *reader).unwrap()
    })
    .await;

    assert_eq!(back, bytes);
}

/// Changing the sharing in the middle of a write is also what a user does with the Settings dialog: nothing a rig does keeps
/// a flag the upload does not look at.
#[tokio::test(flavor = "multi_thread")]
async fn a_change_of_the_sharing_that_leaves_the_folder_writable_does_not_stop_an_upload() {
    let rig = Rig::new().await;
    rig.share_writable();
    let site = rig.fs();
    let bytes = content(2_000_000);

    let mut writer = with(&site, |site| {
        let mut writer = site.create_new(&path("/Photos/steady.bin"), 0o600).unwrap();
        writer.write(&content(300_000), &AtomicBool::new(false)).unwrap();

        writer
    })
    .await;
    // The epoch moves, and the folder is the same and as writable as it was.
    rig.owner
        .link
        .set_sharing(
            &rig.viewer.id(),
            SharingChange::Access {
                access: ShareAccess::Folders,
            },
        )
        .unwrap();

    let data = bytes.clone();
    let finished = on_thread(move || {
        let never = AtomicBool::new(false);
        writer.write(&data[300_000..], &never).unwrap();

        writer.finish(&end(0o600, None), &never)
    })
    .await;

    assert_eq!(finished.meta.unwrap().size, 2_000_000);
    assert_eq!(
        fs::read(rig.shared.join("steady.bin")).unwrap()[300_000..],
        bytes[300_000..]
    );
}

/// A writer whose file is made and then given up early by the engine, as it does for a probe: nothing is left.
#[tokio::test(flavor = "multi_thread")]
async fn a_probe_that_is_made_and_dropped_at_once_leaves_nothing() {
    let rig = Rig::new().await;
    rig.share_writable();
    let site = rig.fs();

    with(&site, |site| {
        for index in 0..5 {
            let writer: Box<dyn RemoteWriter> =
                site.create_new(&path(&format!("/Photos/probe{index}")), 0o600).unwrap();
            drop(writer);
        }
    })
    .await;

    wait_until("every probe is removed", || names_in(&rig.shared).is_empty()).await;
}
