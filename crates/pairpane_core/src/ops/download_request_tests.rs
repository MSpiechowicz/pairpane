//! The request of a download, an upload or a deletion on a server: what `submit` accepts and refuses, how the queue shows it, what it is equal to
//! and which volume it queues on.

use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use pretty_assertions::assert_eq;

use crate::model::{JobId, JobRemote, OpKind, SiteId};
use crate::vfs::{RemoteEntry, RemoteFs, RemoteMeta, RemotePath};

use super::hooks::Hooks;
use super::job::Job;
use super::validate::validate;
use super::volume::VolumeKey;
use super::{Direction, MAX_NAME_UNITS, Refused, Request, Task};

/// A server that answers nothing: these tests look at the request, not at what a download does.
struct Server;

impl RemoteFs for Server {
    fn site(&self) -> SiteId {
        SiteId(7)
    }

    fn label(&self) -> &str {
        "me@files"
    }

    fn read_dir(&self, _: &RemotePath, _: &AtomicBool) -> io::Result<Vec<RemoteEntry>> {
        Err(io::ErrorKind::Unsupported.into())
    }

    fn stat(&self, _: &RemotePath) -> io::Result<Option<RemoteMeta>> {
        Err(io::ErrorKind::Unsupported.into())
    }

    fn read_link(&self, _: &RemotePath) -> io::Result<String> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

fn server() -> Arc<dyn RemoteFs> {
    Arc::new(Server)
}

fn names(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

fn download(kind: OpKind, items: &[&str]) -> Request {
    Request::download(
        kind,
        server(),
        RemotePath::new("/srv/data").expect("path"),
        names(items),
        PathBuf::from("/home/me"),
        false,
    )
}

fn remove(items: &[&str]) -> Request {
    Request::remote_delete(server(), RemotePath::new("/srv/data").expect("path"), names(items))
}

fn upload(kind: OpKind, items: &[&str]) -> Request {
    Request::upload(
        kind,
        PathBuf::from("/home/me"),
        names(items),
        server(),
        RemotePath::new("/srv/data").expect("path"),
        false,
    )
}

#[test]
fn a_download_is_a_copy_or_a_move_with_no_local_source_folder() {
    let request = download(OpKind::Move, &["a", "b"]);

    assert_eq!(request.kind, OpKind::Move);
    assert_eq!(request.from, PathBuf::new());
    assert_eq!(request.to, PathBuf::from("/home/me"));
    assert_eq!(request.task.kind(), None);
    assert!(matches!(&request.task, Task::Remote(job) if job.direction == Direction::Download));
}

#[test]
fn submit_accepts_a_download_that_copies_or_moves() {
    assert_eq!(validate(&download(OpKind::Copy, &["a", "b c", ".hidden"])), Ok(()));
    assert_eq!(validate(&download(OpKind::Move, &["a"])), Ok(()));
}

#[test]
fn submit_refuses_a_download_of_any_other_kind() {
    for kind in [OpKind::Checksum, OpKind::Extract, OpKind::Sync, OpKind::Rename] {
        assert_eq!(validate(&download(kind, &["a"])), Err(Refused::InvalidTask), "{kind:?}");
    }
}

#[test]
fn an_upload_is_a_copy_or_a_move_with_no_local_target_folder() {
    let request = upload(OpKind::Move, &["a", "b"]);

    assert_eq!(request.kind, OpKind::Move);
    assert_eq!(request.from, PathBuf::from("/home/me"));
    assert_eq!(request.to, PathBuf::new());
    assert_eq!(request.task.kind(), None);
    assert!(
        matches!(&request.task, Task::Remote(job) if job.direction == Direction::Upload && job.dir.as_str() == "/srv/data")
    );
}

#[test]
fn submit_accepts_an_upload_that_copies_or_moves() {
    assert_eq!(validate(&upload(OpKind::Copy, &["a", "b c", ".hidden"])), Ok(()));
    assert_eq!(validate(&upload(OpKind::Move, &["a"])), Ok(()));
}

#[test]
fn submit_refuses_an_upload_of_any_other_kind() {
    for kind in [OpKind::Checksum, OpKind::Extract, OpKind::Sync, OpKind::Rename] {
        assert_eq!(validate(&upload(kind, &["a"])), Err(Refused::InvalidTask), "{kind:?}");
    }
}

#[test]
fn the_names_of_an_upload_are_plain_names_of_this_computer_that_fit() {
    assert_eq!(validate(&upload(OpKind::Copy, &[])), Err(Refused::InvalidNames));
    assert_eq!(validate(&upload(OpKind::Copy, &["a", "a"])), Err(Refused::InvalidNames));

    for name in ["", ".", "..", "a/b", "a\0b"] {
        assert_eq!(
            validate(&upload(OpKind::Copy, &[name])),
            Err(Refused::InvalidNames),
            "{name:?}"
        );
    }

    let long = "a".repeat(MAX_NAME_UNITS + 1);
    assert_eq!(validate(&upload(OpKind::Copy, &[&long])), Err(Refused::NamesTooLarge));
}

#[test]
fn the_names_of_a_download_are_the_servers_plain_names_that_fit() {
    assert_eq!(validate(&download(OpKind::Copy, &[])), Err(Refused::InvalidNames));
    assert_eq!(
        validate(&download(OpKind::Copy, &["a", "a"])),
        Err(Refused::InvalidNames)
    );

    for name in ["", ".", "..", "a/b", "/a", "a\0b"] {
        assert_eq!(
            validate(&download(OpKind::Copy, &[name])),
            Err(Refused::InvalidNames),
            "{name:?}"
        );
    }

    let long = "a".repeat(MAX_NAME_UNITS + 1);
    assert_eq!(validate(&download(OpKind::Copy, &[&long])), Err(Refused::NamesTooLarge));
}

#[test]
fn a_name_this_computer_cannot_use_is_still_accepted() {
    // Windows reads these as a stream and a device; the run skips them and counts them.
    assert_eq!(validate(&download(OpKind::Copy, &["a:b", "NUL", "dots.."])), Ok(()));
}

#[test]
fn the_queue_shows_the_server_folder_as_the_source() {
    let view = Job::new(JobId(1), download(OpKind::Copy, &["a", "b"])).view().clone();

    assert_eq!(view.from, "me@files: /srv/data");
    assert_eq!(view.to, "/home/me");
    assert_eq!(view.label, "2 items");
    assert_eq!(
        view.remote,
        Some(JobRemote {
            site: SiteId(7),
            dir: "/srv/data".to_owned()
        })
    );
}

#[test]
fn a_job_between_local_folders_has_no_remote_side() {
    let request = Request {
        kind: OpKind::Copy,
        from: PathBuf::from("/a"),
        names: names(&["x"]),
        to: PathBuf::from("/b"),
        verify: false,
        task: Task::Transfer,
    };
    let view = Job::new(JobId(1), request).view().clone();

    assert_eq!((view.from.as_str(), view.to.as_str()), ("/a", "/b"));
    assert_eq!(view.remote, None);
}

#[test]
fn requests_are_equal_for_the_same_server_and_folder() {
    equal_for_the_same_server_and_folder(|fs, dir| {
        Request::download(
            OpKind::Copy,
            fs.clone(),
            RemotePath::new(dir).expect("path"),
            names(&["a"]),
            PathBuf::from("/home/me"),
            false,
        )
    });
}

/// `make` makes a request for the server `fs` and its folder `dir`: two for the same server and folder are equal, and a
/// request for another folder, or for another connection, is not.
fn equal_for_the_same_server_and_folder(make: impl Fn(&Arc<dyn RemoteFs>, &str) -> Request) {
    let fs = server();

    assert_eq!(make(&fs, "/srv"), make(&fs, "/srv"));
    assert_ne!(make(&fs, "/srv"), make(&fs, "/srv/x"));
    assert_ne!(make(&fs, "/srv"), make(&server(), "/srv"), "another connection");
}

#[test]
fn a_remote_job_is_debugged_by_its_site_folder_and_direction() {
    let request = download(OpKind::Copy, &["a"]);

    assert_eq!(
        format!("{:?}", request.task),
        r#"Remote(RemoteJob { direction: Download, site: SiteId(7), dir: RemotePath("/srv/data") })"#
    );
}

#[test]
fn the_queue_shows_the_server_folder_as_the_target() {
    let view = Job::new(JobId(1), upload(OpKind::Copy, &["a", "b"])).view().clone();

    assert_eq!(view.from, "/home/me");
    assert_eq!(view.to, "me@files: /srv/data");
    assert_eq!(view.label, "2 items");
    assert_eq!(
        view.remote,
        Some(JobRemote {
            site: SiteId(7),
            dir: "/srv/data".to_owned()
        })
    );
}

#[test]
fn an_upload_is_equal_to_another_for_the_same_server_and_folder_and_differs_from_a_download_of_them() {
    equal_for_the_same_server_and_folder(|fs, dir| {
        Request::upload(
            OpKind::Copy,
            PathBuf::from("/home/me"),
            names(&["a"]),
            fs.clone(),
            RemotePath::new(dir).expect("path"),
            false,
        )
    });
    assert_eq!(
        format!("{:?}", upload(OpKind::Copy, &["a"]).task),
        r#"Remote(RemoteJob { direction: Upload, site: SiteId(7), dir: RemotePath("/srv/data") })"#
    );
}

#[test]
fn uploads_queue_on_their_site_and_every_other_job_on_the_volume_of_its_target() {
    let hooks = Hooks {
        keyer: Some(Arc::new(|target| {
            VolumeKey::Named(target.to_string_lossy().into_owned())
        })),
        ..Hooks::default()
    };
    let uploaded = hooks.key_of_request(&upload(OpKind::Copy, &["a"]));
    let elsewhere = Request {
        from: PathBuf::from("/elsewhere"),
        ..upload(OpKind::Move, &["b"])
    };

    assert_eq!(uploaded, VolumeKey::Remote(SiteId(7)));
    assert_eq!(hooks.key_of_request(&elsewhere), uploaded, "whatever the folder here");
    assert_eq!(
        hooks.key_of_request(&download(OpKind::Copy, &["a"])),
        VolumeKey::Named("/home/me".to_owned()),
        "a download keys on its target folder"
    );
}

#[test]
fn a_deletion_is_a_job_of_its_own_kind_with_no_folder_on_this_computer() {
    let request = remove(&["a", "b"]);

    assert_eq!(request.kind, OpKind::Delete);
    assert_eq!(request.from, PathBuf::new());
    assert_eq!(request.to, PathBuf::new());
    assert!(!request.verify);
    assert_eq!(request.task.kind(), Some(OpKind::Delete));
    assert!(
        matches!(&request.task, Task::Remote(job) if job.direction == Direction::Remove && job.dir.as_str() == "/srv/data")
    );
}

#[test]
fn submit_accepts_a_deletion_of_the_servers_names() {
    // Names this computer cannot use are the server's to hold and to lose.
    assert_eq!(
        validate(&remove(&["a", "b c", ".hidden", "a:b", "NUL", "dots.."])),
        Ok(())
    );
}

#[test]
fn the_names_of_a_deletion_are_the_servers_plain_names_that_fit() {
    assert_eq!(validate(&remove(&[])), Err(Refused::InvalidNames));
    assert_eq!(validate(&remove(&["a", "a"])), Err(Refused::InvalidNames));

    for name in ["", ".", "..", "a/b", "/a", "a\0b"] {
        assert_eq!(validate(&remove(&[name])), Err(Refused::InvalidNames), "{name:?}");
    }

    let long = "a".repeat(MAX_NAME_UNITS + 1);
    assert_eq!(validate(&remove(&[&long])), Err(Refused::NamesTooLarge));
}

#[test]
fn a_deletion_is_never_a_copy_a_move_or_any_other_kind_and_only_a_deletion_is_one() {
    for kind in [OpKind::Copy, OpKind::Move, OpKind::Rename, OpKind::Sync] {
        let request = Request { kind, ..remove(&["a"]) };

        assert_eq!(validate(&request), Err(Refused::InvalidTask), "{kind:?}");
    }

    assert_eq!(validate(&download(OpKind::Delete, &["a"])), Err(Refused::InvalidTask));
    assert_eq!(validate(&upload(OpKind::Delete, &["a"])), Err(Refused::InvalidTask));
}

#[test]
fn the_queue_shows_the_server_folder_of_a_deletion_as_the_source_and_no_target() {
    let view = Job::new(JobId(1), remove(&["a"])).view().clone();

    assert_eq!(view.kind, OpKind::Delete);
    assert_eq!(view.from, "me@files: /srv/data");
    assert_eq!(view.to, "");
    assert_eq!(view.label, "a");
    assert_eq!(view.items, 1);
    assert_eq!(
        view.remote,
        Some(JobRemote {
            site: SiteId(7),
            dir: "/srv/data".to_owned()
        })
    );
}

#[test]
fn a_deletion_is_equal_to_another_for_the_same_server_and_folder_and_to_nothing_else() {
    equal_for_the_same_server_and_folder(|fs, dir| {
        Request::remote_delete(fs.clone(), RemotePath::new(dir).expect("path"), names(&["a"]))
    });
    assert_eq!(
        format!("{:?}", remove(&["a"]).task),
        r#"Remote(RemoteJob { direction: Remove, site: SiteId(7), dir: RemotePath("/srv/data") })"#
    );
    assert_ne!(remove(&["a"]).task, download(OpKind::Copy, &["a"]).task);
}

#[test]
fn a_deletion_queues_on_its_site_behind_the_uploads_to_it() {
    let hooks = Hooks {
        keyer: Some(Arc::new(|target| {
            VolumeKey::Named(target.to_string_lossy().into_owned())
        })),
        ..Hooks::default()
    };

    assert_eq!(hooks.key_of_request(&remove(&["a"])), VolumeKey::Remote(SiteId(7)));
    assert_eq!(
        hooks.key_of_request(&remove(&["a"])),
        hooks.key_of_request(&upload(OpKind::Copy, &["a"]))
    );
}
