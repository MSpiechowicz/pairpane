//! The clipboard of Windows says what it is through its sequence number (it grows with every change) and its registered
//! formats (see `names.rs` for the ones that mark a secret). Every call used here is a safe function of `clipboard-win`
//! (`seq_num`, `register_format`, `is_format_avail`, `Clipboard::new_attempts` and `get`).

use std::cell::Cell;

use clipboard_win::formats::RawData;
use clipboard_win::{Clipboard, SysResult, get, is_format_avail, register_format, seq_num};

use super::names::{self, Flag};
use crate::clipboard::backend::Concealment;

/// How many times the clipboard is tried to be opened to read a flag, 5 ms apart: another program can hold it.
const OPEN_ATTEMPTS: usize = 5;

/// The change number of the clipboard; none when the system does not give one (no access).
pub fn token() -> Option<u64> {
    seq_num().map(|number| u64::from(number.get()))
}

/// Whether the format `name` is on the clipboard; `None` when the system would not register the name, which is not knowing.
/// Needs no open clipboard.
fn listed(name: &str) -> Option<bool> {
    register_format(name).map(|format| is_format_avail(format.get()))
}

/// What the flag format `name` holds; needs the clipboard open (`open` is the result of opening it, made when a flag is
/// there). `is_listed` says whether the format is on the clipboard.
fn flag(name: &str, is_listed: &dyn Fn(&str) -> bool, open: Option<&SysResult<Clipboard>>) -> Flag {
    if !is_listed(name) {
        return Flag::Absent;
    }
    let (Some(Ok(_)), Some(format)) = (open, register_format(name)) else {
        return Flag::Unreadable;
    };

    match get::<Vec<u8>, _>(RawData(format.get())) {
        Ok(bytes) => names::flag_of(&bytes),
        Err(_) => Flag::Unreadable,
    }
}

/// Whether what is on the clipboard is marked as a secret. A flag that is there and cannot be read is a secret. A format that
/// could not be looked for (the system would not register its name) leaves it unknown, unless another mark settles it.
pub fn concealment() -> Concealment {
    let not_looked_for = Cell::new(false);
    let is_listed = |name: &str| {
        listed(name).unwrap_or_else(|| {
            not_looked_for.set(true);

            false
        })
    };

    // Opened only when a flag is on the clipboard, and held while they are read.
    let any_flag = names::WINDOWS_FLAG_FORMATS.iter().any(|name| is_listed(name));
    let open = any_flag.then(|| Clipboard::new_attempts(OPEN_ATTEMPTS));

    if names::windows_concealed(&is_listed, |name| flag(name, &is_listed, open.as_ref())) {
        Concealment::Concealed
    } else if not_looked_for.get() {
        Concealment::Unknown
    } else {
        Concealment::Plain
    }
}
