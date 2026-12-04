//! WebAssembly plugins for Pairpane: content columns, viewers and archive readers.
//!
//! A plugin is a WebAssembly component of one of three worlds in `wit/plugin.wit`. A `pairpane:plugin/column` plugin
//! describes one column and, for a file, gives the text of its cell. A `pairpane:plugin/viewer` plugin describes a view
//! and the file name endings it shows, and for a whole file gives a text or a picture (RGBA pixels), or nothing. A
//! `pairpane:plugin/archive` plugin names the file endings it reads, lists a whole archive and then reads its entries one by
//! one ([`Plugin::open_archive`], [`ArchiveSession::read`]). Which one
//! a file is, is found when it is loaded ([`Info::kind`]). Loading and running is done by Wasmtime, in the app's own
//! process.
//!
//! # Trust model
//!
//! A plugin file is untrusted code that the user chose to enable. The sandbox is the WebAssembly one:
//!
//! - A plugin has no imports at all: no file system, no clock, no network, no random numbers, no WASI and no function of
//!   the app. A component that imports anything is refused ([`LoadError::HasImports`]).
//! - A column sees only what a call hands it: the file's name (never its folder), its full size and the first bytes it
//!   declared (at most 64 MiB). A viewer sees the file's name and the whole file, at most 64 MiB; a bigger file is not
//!   handed over at all ([`RunError::InputTooBig`]).
//! - Every call has its own fresh instance, a memory budget, a time limit, a stack limit and a limit on what the host
//!   copies out of it. A column gets the head plus 32 MiB of work memory (at most 96 MiB) and 500 ms; a viewer gets the
//!   file plus 96 MiB (at most 192 MiB, so 160 MiB with the 64 MiB file limit) and 2 s; `describe` gets 1 s. A call is stopped by the epoch clock, which also
//!   notices a cancel within about 10 ms.
//! - What it returns is checked: a column's texts are limited (a long value is refused, not cut), controls and direction
//!   overrides are replaced, a sort key must match the declared kind. A viewer's text is limited to 8 MiB (refused, not
//!   cut) and kept as it is, because it is shown as the content of a file; its picture must have sides of 1 to 16384
//!   pixels, at most 16 Mpx, and exactly as many bytes as its size says. The names, labels and file name endings it
//!   describes itself with are checked and cleaned.
//! - An archive session is the one case of an instance that lives for more than a call: one store for the listing and
//!   the reads of one archive, each call with its own 10 s and host-call allowance and one memory budget for all of them
//!   (the archive plus 96 MiB, at most 192 MiB). A failed call ends the session. An archive over 64 MiB is not handed
//!   over, a listing is at most 20,000 entries, and an entry at most 64 MiB.
//! - Failures are reported with the fixed texts of [`LoadError`] and [`RunError`]; nothing a plugin or Wasmtime says is
//!   passed on.
//!
//! The one limit not covered is compiling: a big or crafted file may take a while to compile, so [`Host::load`] belongs
//! on a thread that may block. Compiled code is never cached on disk and never loaded from disk, so nothing here is
//! `unsafe`.

mod archive;
mod bindings;
mod engine;
mod error;
mod run;
mod ticker;
mod types;
mod validate;

#[cfg(test)]
mod tests;

// Plugins to try the host with, for its own tests and for those of the app.
#[cfg(any(test, feature = "test-support"))]
pub mod testing;

pub use archive::ArchiveSession;
pub use engine::{Host, Plugin};
pub use error::{LoadError, RunError, Unavailable};
pub use types::{
    ArchiveEntry, Cell, Info, Kind, Limits, MAX_ARCHIVE_ENTRIES, MAX_ARCHIVE_ENTRY, MAX_ARCHIVE_INPUT, MAX_HEAD_BYTES,
    MAX_PLUGIN_BYTES, MAX_VIEW_INPUT, MAX_VIEW_PIXELS, MAX_VIEW_SIDE, SortKey, SortKind, View,
};
