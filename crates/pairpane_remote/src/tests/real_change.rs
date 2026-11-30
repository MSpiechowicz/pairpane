//! What renaming, making folders and deleting depend on, against the real OpenSSH `sftp-server` (see `real_sftp`): that a
//! link is renamed and removed as the link, that nothing replaces a link that leads nowhere because the caller looked at
//! the name first, that a folder that is not empty and a link to a folder are not removed as folders, and that a whole delete
//! job comes out right. The tests skip, with a note, on a machine without the program, unless
//! `PAIRPANE_REQUIRE_SFTP_SERVER` is set.

use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::symlink;
use std::path::Path;

use pairpane_core::ops::{make_server_folders, rename_on_server};
use pretty_assertions::assert_eq;

use super::down_rig::{Rig, tree};
use super::path;
use super::real_sftp::{abs, real};
use super::remote_change::links::{assert_only_links_went, put_linked_tree};

/// The server folder `name` (below the server's root) as a path the real server takes.
fn dir(rig: &Rig, name: &str) -> pairpane_core::vfs::RemotePath {
    path(&abs(rig, name))
}

#[test]
fn an_item_is_renamed_as_what_it_is_and_never_onto_a_link_that_leads_nowhere() {
    let Some(rig) = real() else { return };

    rig.h.server.put("up/file", b"file");
    rig.h.server.put("up/target.txt", b"target");
    fs::create_dir_all(rig.on_server("up/folder/inner")).expect("folder");
    symlink("target.txt", rig.on_server("up/link")).expect("link");
    symlink("nowhere", rig.on_server("up/dangling")).expect("link");

    // The real server looks at the new name through links, so it would replace a link that leads nowhere with a folder or
    // a link: the look of the caller is what keeps it.
    for from in ["file", "folder", "link"] {
        let error = rename_on_server(&*rig.fs, &dir(&rig, "up"), from, "dangling").expect_err("taken");

        assert_eq!(error.kind(), ErrorKind::AlreadyExists, "{from}");
    }

    assert_eq!(
        fs::read_link(rig.on_server("up/dangling")).expect("link"),
        Path::new("nowhere")
    );
    assert!(rig.on_server("up/folder/inner").is_dir());
    assert!(!rig.on_server("up/nowhere").exists());

    for (from, to) in [("file", "file2"), ("folder", "folder2"), ("link", "link2")] {
        rename_on_server(&*rig.fs, &dir(&rig, "up"), from, to).expect("renamed to a free name");
    }

    assert_eq!(fs::read(rig.on_server("up/file2")).expect("file"), b"file");
    assert!(rig.on_server("up/folder2/inner").is_dir());
    assert_eq!(
        fs::read_link(rig.on_server("up/link2")).expect("link"),
        Path::new("target.txt")
    );
    assert_eq!(fs::read(rig.on_server("up/target.txt")).expect("target"), b"target");

    let missing = rename_on_server(&*rig.fs, &dir(&rig, "up"), "none", "new").expect_err("missing");

    assert_eq!(missing.kind(), ErrorKind::NotFound);
    assert_eq!(missing.to_string(), "This item or its folder no longer exists.");
}

#[test]
fn nested_folders_are_made_by_the_real_server_and_a_link_on_the_way_is_refused() {
    let Some(rig) = real() else { return };

    rig.h.server.put("up/keep", b"x");
    fs::create_dir(rig.on_server("elsewhere")).expect("folder");
    symlink("../elsewhere", rig.on_server("up/link")).expect("link");

    assert_eq!(
        make_server_folders(&*rig.fs, &dir(&rig, "up"), "a/b/c").expect("made"),
        "a"
    );
    assert_eq!(tree(&rig.on_server("up/a")), ["b/", "b/c/"]);

    let error = make_server_folders(&*rig.fs, &dir(&rig, "up"), "link/inside").expect_err("a link on the way");

    assert_eq!(error.kind(), ErrorKind::InvalidInput);
    assert_eq!(tree(&rig.on_server("elsewhere")), Vec::<String>::new());
}

#[test]
fn removing_a_file_removes_a_link_as_the_link_and_a_folder_is_not_removed_through_one() {
    let Some(rig) = real() else { return };

    rig.h.server.put("up/target.txt", b"target");
    rig.h.server.put("up/folder/inner.txt", b"inner");
    rig.h.server.put("up/full/inner.txt", b"inner");
    symlink("target.txt", rig.on_server("up/file-link")).expect("link");
    symlink("folder", rig.on_server("up/dir-link")).expect("link");
    symlink("nowhere", rig.on_server("up/dangling")).expect("link");

    for link in ["file-link", "dir-link", "dangling"] {
        rig.fs
            .remove_file(&dir(&rig, &format!("up/{link}")))
            .expect("the link is removed");

        assert!(
            fs::symlink_metadata(rig.on_server(&format!("up/{link}"))).is_err(),
            "{link}"
        );
    }

    assert_eq!(fs::read(rig.on_server("up/target.txt")).expect("target"), b"target");
    assert_eq!(fs::read(rig.on_server("up/folder/inner.txt")).expect("inner"), b"inner");

    symlink("folder", rig.on_server("up/dir-link")).expect("link");

    assert!(
        rig.fs.remove_dir(&dir(&rig, "up/dir-link")).is_err(),
        "a link is not removed as a folder"
    );
    assert!(fs::symlink_metadata(rig.on_server("up/dir-link")).is_ok_and(|meta| meta.is_symlink()));
    assert_eq!(fs::read(rig.on_server("up/folder/inner.txt")).expect("inner"), b"inner");

    assert!(
        rig.fs.remove_dir(&dir(&rig, "up/full")).is_err(),
        "a folder that is not empty stays"
    );
    assert_eq!(fs::read(rig.on_server("up/full/inner.txt")).expect("inner"), b"inner");
}

#[test]
fn a_delete_job_removes_a_tree_with_links_and_leaves_what_they_lead_to() {
    let Some(mut rig) = real() else { return };

    put_linked_tree(&rig);
    rig.h.server.put("data/tree/deep/deeper/b.bin", b"b");
    rig.h.server.put("data/single.txt", b"single");
    fs::create_dir_all(rig.on_server("data/tree/empty")).expect("folder");

    let ended = rig.delete(&abs(&rig, "data"), &["tree", "single.txt", "top-link"]);

    assert_only_links_went(&rig, &ended);
}
