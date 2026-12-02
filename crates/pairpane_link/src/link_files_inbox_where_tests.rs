//! Where the Inbox is: the default, the folder the user chose, and the folders that cannot be one.

use std::fs;
use std::path::Path;

use pretty_assertions::assert_eq;

use super::files_tests::{Rig, list, on_thread};
use super::files_upload_tests::names_in;
use super::files_write_tests::{end, upload, with};
use crate::error::Error;

#[tokio::test(flavor = "multi_thread")]
async fn the_inbox_is_where_it_was_put_and_back_at_the_default() {
    let rig = Rig::new().await;
    let link = &rig.owner.link;
    let chosen = rig.area.path().join("chosen");
    fs::create_dir(&chosen).unwrap();
    let site = rig.fs();

    let at_first = link.inbox().unwrap();
    assert_eq!(
        (at_first.path.as_deref(), at_first.chosen),
        (Some(rig.inbox.to_str().unwrap()), false)
    );

    let moved = link.set_inbox(Some(&chosen)).unwrap();
    assert_eq!(
        (moved.path.as_deref(), moved.chosen),
        (Some(chosen.to_str().unwrap()), true)
    );
    assert_eq!(link.inbox().unwrap(), moved);
    assert_eq!(
        crate::sharing::chosen_inbox(rig.owner.dir.path()).unwrap(),
        Some(chosen.clone())
    );
    // The next request goes there.
    with(&site, |site| {
        upload(site, "/Inbox/here.txt", b"x", end(0o600, None))
            .unwrap()
            .meta
            .unwrap();
    })
    .await;
    assert_eq!(names_in(&chosen), ["here.txt"]);
    assert!(!rig.inbox.exists());

    let reset = link.set_inbox(None).unwrap();
    assert_eq!(
        (reset.path.as_deref(), reset.chosen),
        (Some(rig.inbox.to_str().unwrap()), false)
    );
    assert_eq!(crate::sharing::chosen_inbox(rig.owner.dir.path()).unwrap(), None);
    assert!(list(&site, "/Inbox").await.unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_that_cannot_be_an_inbox_is_refused_and_nothing_changes() {
    let rig = Rig::new().await;
    let link = &rig.owner.link;
    let file = rig.area.path().join("file");
    fs::write(&file, b"f").unwrap();
    let inside_data = rig.owner.dir.path().join("inbox");
    fs::create_dir(&inside_data).unwrap();

    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut refused = vec![
        link.set_inbox(Some(Path::new("relative/folder"))),
        link.set_inbox(Some(&rig.area.path().join("missing"))),
        link.set_inbox(Some(&file)),
        link.set_inbox(Some(rig.owner.dir.path())),
        link.set_inbox(Some(&inside_data)),
    ];
    #[cfg(unix)]
    {
        let real = rig.area.path().join("real");
        fs::create_dir(&real).unwrap();
        std::os::unix::fs::symlink(&real, rig.area.path().join("link")).unwrap();
        refused.push(link.set_inbox(Some(&rig.area.path().join("link"))));
    }

    for result in refused {
        assert!(matches!(result, Err(Error::InvalidShare)), "{result:?}");
    }
    let now = link.inbox().unwrap();
    assert_eq!(
        (now.path.as_deref(), now.chosen),
        (Some(rig.inbox.to_str().unwrap()), false)
    );
    assert_eq!(crate::sharing::chosen_inbox(rig.owner.dir.path()).unwrap(), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_inbox_that_was_chosen_is_read_from_the_file_without_the_service() {
    let rig = Rig::new().await;
    let chosen = rig.area.path().join("chosen");
    fs::create_dir(&chosen).unwrap();
    rig.owner.link.set_inbox(Some(&chosen)).unwrap();
    let dir = rig.owner.dir.path().to_owned();

    let seen = on_thread(move || crate::sharing::chosen_inbox(&dir).unwrap()).await;

    assert_eq!(seen, Some(chosen));
}

/// A device makes new files anywhere in the Inbox, so the Inbox is never where that would be a startup file of the user.
#[tokio::test(flavor = "multi_thread")]
async fn the_home_folder_what_holds_it_and_a_disk_root_cannot_be_the_inbox() {
    let rig = Rig::new().await;
    let link = &rig.owner.link;
    let refused = [
        link.set_inbox(Some(&rig.home)),
        link.set_inbox(Some(rig.home.parent().unwrap())),
        link.set_inbox(Some(Path::new(std::path::MAIN_SEPARATOR_STR))),
    ];

    for result in refused {
        assert!(matches!(result, Err(Error::InvalidShare)), "{result:?}");
    }
    assert_eq!(crate::sharing::chosen_inbox(rig.owner.dir.path()).unwrap(), None);

    // A folder inside the home folder is fine.
    let inside = rig.home.join("received");
    fs::create_dir(&inside).unwrap();
    assert_eq!(link.set_inbox(Some(&inside)).unwrap().path.as_deref(), inside.to_str());
}
