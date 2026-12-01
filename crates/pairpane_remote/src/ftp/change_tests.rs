use std::io;

use pretty_assertions::assert_eq;

use super::{make_verdict, remove_verdict, rename_verdict};
use crate::ftp::error::from_reply;

/// What a `550` of a call that changes something says: a refusal.
fn refused() -> io::Error {
    from_reply(550, false)
}

fn said(error: &io::Error) -> (io::ErrorKind, String) {
    (error.kind(), error.to_string())
}

#[test]
fn a_refused_removal_of_a_name_that_is_gone_is_not_found_and_otherwise_stays_a_refusal() {
    assert_eq!(
        said(&remove_verdict(refused(), Some(false))),
        (io::ErrorKind::NotFound, "no such file or folder".to_owned())
    );

    for there in [Some(true), None] {
        assert_eq!(
            said(&remove_verdict(refused(), there)),
            (io::ErrorKind::Other, "the server refused it".to_owned())
        );
    }
}

#[test]
fn a_refused_new_folder_over_a_name_that_is_taken_is_already_exists_and_otherwise_stays_a_refusal() {
    assert_eq!(make_verdict(refused(), Some(true)).kind(), io::ErrorKind::AlreadyExists);

    for there in [Some(false), None] {
        assert_eq!(
            said(&make_verdict(refused(), there)),
            (io::ErrorKind::Other, "the server refused it".to_owned())
        );
    }
}

#[test]
fn a_refused_rename_is_a_missing_source_before_a_taken_target_before_a_refusal() {
    // A source that is gone: the target is not even looked at.
    assert_eq!(
        rename_verdict(refused(), Some(false), || unreachable!("the target is not looked at")).kind(),
        io::ErrorKind::NotFound
    );
    assert_eq!(
        rename_verdict(refused(), Some(true), || Some(true)).kind(),
        io::ErrorKind::AlreadyExists
    );

    for (from, to) in [(Some(true), Some(false)), (Some(true), None)] {
        assert_eq!(
            said(&rename_verdict(refused(), from, || to)),
            (io::ErrorKind::Other, "the server refused it".to_owned())
        );
    }

    // A look that failed says nothing: the refusal stands.
    assert_eq!(
        said(&rename_verdict(refused(), None, || unreachable!(
            "no look of the target"
        ))),
        (io::ErrorKind::Other, "the server refused it".to_owned())
    );
}
