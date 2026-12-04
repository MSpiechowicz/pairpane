//! The plain data of the public API: what a plugin says about itself, what it answers with, and the limits it runs under.
//! A plugin is a content column, a viewer or an archive reader; they share the identity fields and differ in [`Kind`].

use std::time::Duration;

/// The largest plugin file that is compiled, 16 MiB. A bigger file is refused with `LoadError::TooBig` before anything
/// reads it as WebAssembly.
pub const MAX_PLUGIN_BYTES: usize = 16 * 1024 * 1024;

/// The most bytes of the start of a file a plugin may ask to read, 64 MiB.
pub const MAX_HEAD_BYTES: u32 = 64 * 1024 * 1024;

/// The most bytes of a file a viewer plugin is handed (the whole file), 64 MiB. A bigger file is not shown by a plugin.
pub const MAX_VIEW_INPUT: usize = 64 * 1024 * 1024;

/// The most bytes of an archive a plugin is handed (the whole archive), 64 MiB. A bigger archive is not read by a plugin.
pub const MAX_ARCHIVE_INPUT: usize = 64 * 1024 * 1024;

/// The most entries an archive plugin may list.
pub const MAX_ARCHIVE_ENTRIES: usize = 20_000;

/// The largest entry of an archive a plugin may list or return, 64 MiB.
pub const MAX_ARCHIVE_ENTRY: u64 = 64 * 1024 * 1024;

/// The most pixels of a picture a viewer plugin may return, 16 Mpx (a 4096 by 4096 picture).
pub const MAX_VIEW_PIXELS: u64 = 16 * 1024 * 1024;

/// The longest side of a picture a viewer plugin may return, in pixels.
pub const MAX_VIEW_SIDE: u32 = 16_384;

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
    /// How long one `view` call may run (default 2 s).
    pub view_time: Duration,
    /// The most bytes of a file a `view` call is handed (default [`MAX_VIEW_INPUT`]); a bigger file is refused with
    /// `RunError::InputTooBig` before the plugin runs.
    pub max_view_input: usize,
    /// The memory a `view` call gets on top of the file it was handed (default 96 MiB: up to 64 MiB for a picture it
    /// builds plus 32 MiB of work).
    pub view_memory: usize,
    /// The most memory any `view` call may have, whatever the file size (default 192 MiB).
    pub max_view_memory: usize,
    /// The longest text, in bytes, a viewer may return (default 8 MiB).
    pub max_view_text: usize,
    /// The most pixels a viewer may return (default [`MAX_VIEW_PIXELS`]).
    pub max_view_pixels: u64,
    /// How long one `entries` call and each `read` call of an archive plugin may run (default 10 s).
    pub archive_time: Duration,
    /// The most bytes of an archive an `entries` call is handed (default [`MAX_ARCHIVE_INPUT`]); a bigger archive is
    /// refused with `RunError::InputTooBig` before the plugin runs. The memory of an archive session reuses
    /// `view_memory` and `max_view_memory`.
    pub max_archive_input: usize,
    /// The most entries an archive plugin may list (default [`MAX_ARCHIVE_ENTRIES`]).
    pub max_archive_entries: usize,
    /// The largest file, in bytes, a listing may declare and a `read` may return (default [`MAX_ARCHIVE_ENTRY`]).
    pub max_archive_entry: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            describe_time: Duration::from_secs(1),
            value_time: Duration::from_millis(500),
            work_memory: 32 * 1024 * 1024,
            max_memory: 96 * 1024 * 1024,
            max_text: 256,
            view_time: Duration::from_secs(2),
            max_view_input: MAX_VIEW_INPUT,
            view_memory: 96 * 1024 * 1024,
            max_view_memory: 192 * 1024 * 1024,
            max_view_text: 8 * 1024 * 1024,
            max_view_pixels: MAX_VIEW_PIXELS,
            archive_time: Duration::from_secs(10),
            max_archive_input: MAX_ARCHIVE_INPUT,
            max_archive_entries: MAX_ARCHIVE_ENTRIES,
            max_archive_entry: MAX_ARCHIVE_ENTRY,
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
/// the texts replaced by U+FFFD.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Info {
    /// Stable identity, `^[a-z0-9][a-z0-9-]{0,31}$`.
    pub id: String,
    /// The name shown in Settings, 1 to 64 characters.
    pub name: String,
    /// The version text shown in Settings, up to 32 characters (may be empty).
    pub version: String,
    /// The column header or the name of the view, 1 to 24 characters.
    pub label: String,
    /// What the plugin is, and what only that kind says about itself.
    pub kind: Kind,
}

/// What a plugin is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    /// A content column.
    Column {
        /// The column width in pixels, clamped to 40 to 320.
        width: u16,
        /// How many bytes of the start of each file the plugin reads (0 for only the name and size), at most 64 MiB.
        head_bytes: u32,
        /// How the column sorts.
        sort: SortKind,
    },
    /// A view of a whole file.
    Viewer {
        /// The file name endings it shows, without the dot: 1 to 16 of them, each 1 to 16 characters of `a-z` and `0-9`
        /// with inner `.`, `-` or `_`, no duplicates.
        extensions: Vec<String>,
    },
    /// A read-only archive format.
    Archive {
        /// The file name endings it reads, with the same rules as a viewer's.
        extensions: Vec<String>,
    },
}

/// One entry of an archive, as the plugin listed it and checked: the path is 1 to 4096 bytes (otherwise as the plugin
/// gave it: the host does not judge what it means, so a caller must not trust it as a safe path), a folder has size 0 and
/// a file at most [`Limits::max_archive_entry`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveEntry {
    /// The path inside the archive, with `/` between the parts.
    pub path: String,
    /// The entry is a folder.
    pub dir: bool,
    /// The size of a file in bytes; 0 for a folder.
    pub size: u64,
    /// The modification time in milliseconds since 1970-01-01 UTC, when the archive has one.
    pub modified: Option<i64>,
}

/// What a viewer shows for one file, checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum View {
    /// Text, at most `Limits::max_view_text` bytes. It is the plugin's own: not cleaned, because it is shown as the
    /// content of a file is.
    Text(String),
    /// A picture of `width` by `height` pixels, 4 bytes per pixel in the order red, green, blue, alpha, row by row from the
    /// top left. `rgba.len()` is exactly `width * height * 4`, and the sides and the pixel count are within the limits.
    Image {
        /// Pixels per row, 1 to 16384.
        width: u32,
        /// Number of rows, 1 to 16384.
        height: u32,
        /// The pixels.
        rgba: Vec<u8>,
    },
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
