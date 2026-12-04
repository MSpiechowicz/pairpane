//! WebAssembly content-column plugins for Pairpane.
//!
//! A plugin is a WebAssembly component (the `pairpane:plugin/column` world in `wit/column.wit`) that describes one column
//! and, for a file, gives the text of its cell. Loading and running is done by Wasmtime, in the app's own process.
//!
//! # Trust model
//!
//! A plugin file is untrusted code that the user chose to enable. The sandbox is the WebAssembly one:
//!
//! - A plugin has no imports at all: no file system, no clock, no network, no random numbers, no WASI and no function of
//!   the app. A component that imports anything is refused ([`LoadError::HasImports`]).
//! - It sees only what a call hands it: the file's name (never its folder), its full size and the first bytes it declared
//!   (at most 64 MiB).
//! - Every call has its own fresh instance, a memory budget (the head plus 32 MiB of work memory, at most 96 MiB), a time
//!   limit (500 ms; 1 s for `describe`), a stack limit and a limit on what the host copies out of it. A call is stopped
//!   by the epoch clock, which also notices a cancel within about 10 ms.
//! - What it returns is checked: texts are limited (a long value is refused, not cut), controls and direction overrides
//!   are replaced, a sort key must match the declared kind.
//! - Failures are reported with the fixed texts of [`LoadError`] and [`RunError`]; nothing a plugin or Wasmtime says is
//!   passed on.
//!
//! The one limit not covered is compiling: a big or crafted file may take a while to compile, so [`Host::load`] belongs
//! on a thread that may block. Compiled code is never cached on disk and never loaded from disk, so nothing here is
//! `unsafe`.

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

pub use engine::{Host, Plugin};
pub use error::{LoadError, RunError, Unavailable};
pub use types::{Cell, Info, Limits, MAX_HEAD_BYTES, MAX_PLUGIN_BYTES, SortKey, SortKind};
