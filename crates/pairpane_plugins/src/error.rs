//! The failures of loading and running a plugin, each with one fixed, plain text.
//!
//! No text from a plugin, from Wasmtime or from the file system is ever put in these, so what reaches the page or a log
//! names neither a path nor a plugin's own words.

use std::fmt;

/// The plugin engine could not start on this system (Wasmtime refused its settings or the platform).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unavailable;

impl fmt::Display for Unavailable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Plugins are not available on this system")
    }
}

impl std::error::Error for Unavailable {}

/// Why a plugin file could not be loaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadError {
    /// The file is larger than [`crate::MAX_PLUGIN_BYTES`]; it was not compiled.
    TooBig,
    /// The file is not a WebAssembly component (garbage, text, or a plain core module), or it lacks the `describe` and
    /// `value` calls of `pairpane:plugin/column`.
    NotAPlugin,
    /// The component imports something. Plugins get no imports: no file system, no clock, no network, no WASI.
    HasImports,
    /// `describe` answered, but not with a usable description (a bad id, an empty name or label, too much to read).
    BadDescription,
    /// `describe` did not finish in time.
    TimedOut,
    /// `describe` asked for more memory than a description may use.
    OutOfMemory,
    /// The plugin trapped, or could not be set up.
    Failed,
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::TooBig => "the plugin file is too big",
            Self::NotAPlugin => "this file is not a Pairpane plugin",
            Self::HasImports => "the plugin asks for access the app does not give",
            Self::BadDescription => "the plugin describes itself in a way the app cannot use",
            Self::TimedOut => "the plugin took too long",
            Self::OutOfMemory => "the plugin used too much memory",
            Self::Failed => "the plugin failed",
        })
    }
}

impl std::error::Error for LoadError {}

/// Why one call of a plugin gave no value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunError {
    /// The call did not finish within the value time limit.
    TimedOut,
    /// The call asked for more memory than its budget.
    OutOfMemory,
    /// The text the plugin returned is longer than allowed (it is refused, not cut).
    TooLong,
    /// The plugin trapped, or could not be set up.
    Failed,
    /// The caller asked to stop (the app is shutting down); the call was interrupted at the next epoch tick.
    Cancelled,
}

impl fmt::Display for RunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::TimedOut => "the plugin took too long",
            Self::OutOfMemory => "the plugin used too much memory",
            Self::TooLong => "the plugin's value is too long",
            Self::Failed => "the plugin failed",
            Self::Cancelled => "the plugin was stopped",
        })
    }
}

impl std::error::Error for RunError {}

/// How a bounded call of the plugin's code ended without an answer; shared by loading and running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stop {
    TimedOut,
    OutOfMemory,
    Cancelled,
    Failed,
}

impl From<Stop> for LoadError {
    fn from(stop: Stop) -> Self {
        match stop {
            Stop::TimedOut => Self::TimedOut,
            Stop::OutOfMemory => Self::OutOfMemory,
            Stop::Cancelled | Stop::Failed => Self::Failed,
        }
    }
}

impl From<Stop> for RunError {
    fn from(stop: Stop) -> Self {
        match stop {
            Stop::TimedOut => Self::TimedOut,
            Stop::OutOfMemory => Self::OutOfMemory,
            Stop::Cancelled => Self::Cancelled,
            Stop::Failed => Self::Failed,
        }
    }
}
