//! The pasteboard of macOS says what it is through its change count (it grows with every change) and its types (see
//! `names.rs` for the ones that mark a secret). Every call used here is a safe method of `objc2-app-kit`
//! (`NSPasteboard::generalPasteboard`, `changeCount` and `types`) and of `objc2-foundation` (`NSArray::to_vec`, and the
//! `Display` of an `NSString`).

use objc2_app_kit::NSPasteboard;

use super::names;
use crate::clipboard::backend::Concealment;

/// The change count of the general pasteboard.
pub fn token() -> Option<u64> {
    let count = NSPasteboard::generalPasteboard().changeCount();

    u64::try_from(count).ok()
}

/// Whether what is on the pasteboard is marked as a secret. A pasteboard that does not say what types it holds (`types` is
/// nil) is not known not to be marked.
pub fn concealment() -> Concealment {
    let Some(types) = NSPasteboard::generalPasteboard().types() else {
        return Concealment::Unknown;
    };
    let names: Vec<String> = types.to_vec().iter().map(|kind| kind.to_string()).collect();

    if names::nspasteboard_concealed(&names) {
        Concealment::Concealed
    } else {
        Concealment::Plain
    }
}
