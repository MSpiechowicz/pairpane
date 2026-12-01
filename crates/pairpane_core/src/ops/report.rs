//! Error texts of a job: what the webview is told when an item or a whole job fails.

use std::io::{self, ErrorKind};

use crate::archive::password_text;
use crate::model::{IpcError, IpcErrorCode};

/// Windows `ERROR_PRIVILEGE_NOT_HELD`: creating a symbolic link without the privilege (or Developer Mode).
pub(super) const WINDOWS_NO_LINK_PRIVILEGE: i32 = 1314;

/// The error to show for `error`. The text never holds a path, so it is safe to display as it is.
///
/// An error made by this module (it carries its own text) is shown with that text; one from the system is told
/// by its kind, as the system's own wording differs between platforms.
pub(super) fn ipc_error(error: &io::Error) -> IpcError {
    if error.raw_os_error() == Some(WINDOWS_NO_LINK_PRIVILEGE) && cfg!(windows) {
        return IpcError::new(
            IpcErrorCode::Forbidden,
            "this system does not let this user create links (it needs Developer Mode or administrator rights)",
        );
    }

    if let Some(text) = password_text(error) {
        return IpcError::new(IpcErrorCode::PasswordRequired, text);
    }

    if error.raw_os_error().is_none()
        && let Some(own) = error.get_ref()
    {
        return IpcError::new(code(error.kind()), own.to_string());
    }

    let message = match error.kind() {
        ErrorKind::NotFound => "it no longer exists",
        ErrorKind::PermissionDenied => "permission denied",
        ErrorKind::AlreadyExists => "something with this name exists already",
        ErrorKind::StorageFull => "the disk is full",
        ErrorKind::QuotaExceeded => "the disk quota is used up",
        ErrorKind::ReadOnlyFilesystem => "the disk is read-only",
        ErrorKind::InvalidFilename => "the system does not accept this name",
        ErrorKind::CrossesDevices => "it is on another disk",
        ErrorKind::ResourceBusy | ErrorKind::ExecutableFileBusy => "it is in use by another program",
        ErrorKind::TimedOut => "the disk did not answer in time",
        _ => "the disk reported an error",
    };

    IpcError::new(code(error.kind()), message)
}

fn code(kind: ErrorKind) -> IpcErrorCode {
    match kind {
        ErrorKind::NotFound => IpcErrorCode::NotFound,
        ErrorKind::PermissionDenied => IpcErrorCode::Forbidden,
        ErrorKind::InvalidInput | ErrorKind::InvalidFilename => IpcErrorCode::InvalidInput,
        ErrorKind::TimedOut => IpcErrorCode::Timeout,
        _ => IpcErrorCode::Io,
    }
}

/// An error of this module with a text of its own, for a rule that no system call reports.
pub(super) fn refusal(kind: ErrorKind, text: &'static str) -> io::Error {
    io::Error::new(kind, text)
}

/// What an error made by [`marked`] says of itself beyond its kind and text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Why {
    /// A folder on a server is not where a job went (see `remote::home`).
    Moved,
    /// The job ends with this error: an item above the one that failed does not report it again.
    Ends,
}

/// The text of an error made by [`marked`], which is shown as it is.
#[derive(Debug)]
struct Marked(Why, &'static str);

impl std::fmt::Display for Marked {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str(self.1)
    }
}

impl std::error::Error for Marked {}

/// [`refusal`] that [`is_marked`] tells from others by `why`: the text and the kind are those of any other refusal.
pub(super) fn marked(kind: ErrorKind, why: Why, text: &'static str) -> io::Error {
    io::Error::new(kind, Marked(why, text))
}

/// Whether `error` was made by [`marked`] for `why`.
pub(super) fn is_marked(error: &io::Error, why: Why) -> bool {
    error
        .get_ref()
        .and_then(|own| own.downcast_ref::<Marked>())
        .is_some_and(|marked| marked.0 == why)
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use crate::archive::{PasswordFault, password_error, password_fault, unverified_password_error};

    use super::*;

    #[test]
    fn a_system_error_is_told_by_its_kind() {
        let error = ipc_error(&io::Error::from(ErrorKind::PermissionDenied));

        assert_eq!(error.code, IpcErrorCode::Forbidden);
        assert_eq!(error.message, "permission denied");
    }

    #[test]
    fn an_error_with_its_own_text_keeps_it() {
        let error = ipc_error(&refusal(ErrorKind::InvalidInput, "the path must be absolute"));

        assert_eq!(error.code, IpcErrorCode::InvalidInput);
        assert_eq!(error.message, "the path must be absolute");
    }

    #[test]
    fn a_full_server_is_told_in_its_own_words_and_not_as_a_full_disk() {
        // What a server's reply `452` and `552` say (see `pairpane_remote`): the kind is the disk's, the text is the server's.
        for text in ["the server has no room for it", "the server's storage limit is used up"] {
            let error = ipc_error(&refusal(ErrorKind::StorageFull, text));

            assert_eq!(error.code, IpcErrorCode::Io);
            assert_eq!(error.message, text);
        }
    }

    #[test]
    fn a_missing_or_wrong_password_is_told_as_a_password_error() {
        let needed = ipc_error(&password_error(PasswordFault::Needed));
        let wrong = ipc_error(&password_error(PasswordFault::Wrong));

        assert_eq!(needed.code, IpcErrorCode::PasswordRequired);
        assert_eq!(needed.message, "needs a password");
        assert_eq!(wrong.code, IpcErrorCode::PasswordRequired);
        assert_eq!(wrong.message, "the password is wrong");
    }

    #[test]
    fn a_password_that_is_refused_by_a_check_that_may_mean_damage_says_so_and_still_says_wrong() {
        let error = unverified_password_error();
        let told = ipc_error(&error);

        assert_eq!(password_fault(&error), Some(PasswordFault::Wrong));
        assert_eq!(told.code, IpcErrorCode::PasswordRequired);
        assert_eq!(told.message, "the password is wrong or the archive is damaged");
        assert!(told.message.to_lowercase().contains("wrong"));
    }

    #[test]
    fn an_unknown_error_is_an_io_error_without_details() {
        let error = ipc_error(&io::Error::from(ErrorKind::Other));

        assert_eq!(error.code, IpcErrorCode::Io);
        assert_eq!(error.message, "the disk reported an error");
    }
}
