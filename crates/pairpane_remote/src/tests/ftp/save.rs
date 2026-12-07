//! Saving a file of an FTP server for the editor (`save_on_server` of `pairpane_core`): the new text is written to a file of
//! its own, given the old file's mode with `SITE CHMOD`, read back, and put in place of the old file. A server that cannot give
//! the mode does not get the file: the old one stays as it was.

use std::fs;
use std::io::ErrorKind;

use pairpane_core::model::RemoteProtocol;
use pretty_assertions::assert_eq;

use super::jobs::settled;
use super::{Ftp, names};
use crate::test_server::ftp::FtpSettings;
use crate::tests::path;
use crate::tests::remote_edit::{opened, save};

/// What a save says of a server that did not take the file's mode.
const MODE_NOT_TAKEN: &str = "the server did not take the file's permissions, so it was not saved";

/// A server with the folder `up` that holds `a.txt` of "old".
fn with_old(settings: FtpSettings, hidden: &[&str]) -> Ftp {
    let ftp = Ftp::new(settings);

    ftp.pool.hide_ftp_features(hidden);
    ftp.server.put("up/a.txt", b"old");

    ftp
}

#[test]
fn a_server_that_cannot_give_the_mode_is_refused_and_the_old_file_stays() {
    for hidden in [&[][..], &["MLST"]] {
        let ftp = with_old(
            FtpSettings {
                chmod: false,
                ..FtpSettings::default()
            },
            hidden,
        );
        let fs = ftp.fs(RemoteProtocol::Ftps);
        let (_, revision) = opened(&*fs, &path("/up"), "a.txt").expect("opened");

        for round in 0..2 {
            let error = save(&*fs, &path("/up"), "a.txt", b"new", (&revision, false)).expect_err("refused");

            assert_eq!(
                (error.kind(), error.to_string().as_str()),
                (ErrorKind::Unsupported, MODE_NOT_TAKEN),
                "{hidden:?} round {round}"
            );
            ftp.assert_clean(&error);
            assert_eq!(fs::read(ftp.server.root().join("up/a.txt")).expect("file"), b"old");
            // The temporary file is removed in the background: the next round starts once it is gone, so its check of
            // the folder does not meet a name that vanishes while the folder is read.
            settled(&ftp.server.root().join("up"), &["a.txt"]);
        }

        assert_eq!(names(&*fs, "/up"), ["a.txt"]);
    }
}

/// Saves that are done need a server that sets the mode: `SITE CHMOD` is there where the server's file system has modes.
#[cfg(unix)]
mod done {
    use std::fs;

    use pairpane_core::model::RemoteProtocol;
    use pretty_assertions::assert_eq;

    use super::with_old;
    use crate::test_server::ftp::FtpSettings;
    use crate::tests::ftp::jobs::settled;
    use crate::tests::path;
    use crate::tests::remote_edit::{assert_changed, force_mine, opened, save, saved};

    #[test]
    fn a_file_is_saved_in_place_of_the_old_one_and_nothing_else_stays() {
        for hidden in [&[][..], &["MLST"]] {
            let ftp = with_old(FtpSettings::default(), hidden);
            let fs = ftp.fs(RemoteProtocol::Ftps);
            let (text, revision) = opened(&*fs, &path("/up"), "a.txt").expect("opened");

            assert_eq!(text, b"old");

            let (size, new_revision) = saved(save(
                &*fs,
                &path("/up"),
                "a.txt",
                b"a longer new text",
                (&revision, false),
            ));

            assert_eq!(size, 17);
            assert_ne!(new_revision, revision, "{hidden:?}");
            assert_eq!(
                fs::read(ftp.server.root().join("up/a.txt")).expect("file"),
                b"a longer new text"
            );
            // The old file that was moved aside and the temporary file are removed.
            settled(&ftp.server.root().join("up"), &["a.txt"]);
            assert_eq!(
                opened(&*fs, &path("/up"), "a.txt").expect("opened").0,
                b"a longer new text"
            );
        }
    }

    #[test]
    fn a_file_that_changed_since_it_was_opened_is_told_of_and_a_forced_save_goes_on() {
        let ftp = with_old(FtpSettings::default(), &[]);
        let fs = ftp.fs(RemoteProtocol::Ftps);
        let (_, revision) = opened(&*fs, &path("/up"), "a.txt").expect("opened");

        ftp.server.put("up/a.txt", b"someone else was here");
        assert_changed(&*fs, &path("/up"), "a.txt", &revision, false);
        assert_eq!(
            fs::read(ftp.server.root().join("up/a.txt")).expect("file"),
            b"someone else was here"
        );

        force_mine(&*fs, &path("/up"), "a.txt", &revision);
        assert_eq!(fs::read(ftp.server.root().join("up/a.txt")).expect("file"), b"mine");

        // A file that is gone is told of as gone.
        fs::remove_file(ftp.server.root().join("up/a.txt")).expect("removed");
        assert_changed(&*fs, &path("/up"), "a.txt", &revision, true);
        settled(&ftp.server.root().join("up"), &[]);
    }
}
