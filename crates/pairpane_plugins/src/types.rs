//! The plain data of the public API: what a plugin says about itself, what it answers with, and the limits it runs under.

use std::time::Duration;

/// The largest plugin file that is compiled, 16 MiB. A bigger file is refused with `LoadError::TooBig` before anything
/// reads it as WebAssembly.
pub const MAX_PLUGIN_BYTES: usize = 16 * 1024 * 1024;

/// The most bytes of the start of a file a plugin may ask to read, 64 MiB.
pub const MAX_HEAD_BYTES: u32 = 64 * 1024 * 1024;

/// The limits one plugin runs under. The defaults are the ones the app uses; tests use smaller ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// How long `describe` may run (default 1 s).
    pub describe_time: Duration,
    /// How long one `value` call may run (default 500 ms).
    pub value_time: Duration,
    /// The memory a call gets on top of the head bytes it was handed (default 32 MiB). The plugin's linear memory,
    /// including its own start, may not grow past `head + work_memory`.
    pub work_memory: usize,
    /// The most memory any call may have, whatever the head size (default 96 MiB, which is 64 MiB of head plus the work
    /// memory).
    pub max_memory: usize,
    /// The longest text, in bytes, a plugin may return as a value or as a sort text (default 256).
    pub max_text: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            describe_time: Duration::from_secs(1),
            value_time: Duration::from_millis(500),
            work_memory: 32 * 1024 * 1024,
            max_memory: 96 * 1024 * 1024,
            max_text: 256,
        }
    }
}

/// How a column of a plugin sorts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortKind {
    /// The column cannot be sorted.
    None,
    /// By a number each value carries.
    Number,
    /// By a text each value carries.
    Text,
}

/// What a plugin says about itself, checked: every field is within the rules, with controls and direction overrides in
/// the texts replaced by U+FFFD and the width clamped to 40 to 320 pixels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Info {
    /// Stable identity, `^[a-z0-9][a-z0-9-]{0,31}$`.
    pub id: String,
    /// The name shown in Settings, 1 to 64 characters.
    pub name: String,
    /// The version text shown in Settings, up to 32 characters (may be empty).
    pub version: String,
    /// The column header, 1 to 24 characters.
    pub label: String,
    /// The column width in pixels, 40 to 320.
    pub width: u16,
    /// How many bytes of the start of each file the plugin reads (0 for only the name and size), at most 64 MiB.
    pub head_bytes: u32,
    /// How the column sorts.
    pub sort: SortKind,
}

/// What a value sorts by. A value with no key sorts last.
#[derive(Debug, Clone, PartialEq)]
pub enum SortKey {
    /// A finite number.
    Number(f64),
    /// A text of at most `Limits::max_text` bytes.
    Text(String),
}

/// One value of the column, checked: its text is within the limit and controls are replaced; its sort key matches the
/// declared [`SortKind`] and is dropped (not an error) when it does not.
#[derive(Debug, Clone, PartialEq)]
pub struct Cell {
    /// What the column shows.
    pub text: String,
    /// What the column sorts by, if anything.
    pub sort: Option<SortKey>,
}
