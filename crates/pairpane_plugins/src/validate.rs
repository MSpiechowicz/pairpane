//! Checks of everything a plugin says. A plugin is untrusted: its words reach the Settings page and the file list, so they
//! are checked against fixed rules and never passed on as they came.
//!
//! Control characters, invisible characters and the Unicode direction overrides (which can make one text read as another)
//! are replaced by U+FFFD. Texts that are too long are refused, never cut: a cut text would be a value the plugin did not give.

use std::collections::HashSet;

use crate::bindings::archive::{ArchiveEntry as RawEntry, ArchiveInfo as RawArchiveInfo};
use crate::bindings::column::{Cell as RawCell, Info as RawInfo, SortKey as RawSortKey, SortKind as RawSortKind};
use crate::bindings::viewer::{Output as RawOutput, ViewerInfo as RawViewerInfo};
use crate::error::{LoadError, RunError};
use crate::types::{ArchiveEntry, Cell, Info, Kind, Limits, MAX_HEAD_BYTES, MAX_VIEW_SIDE, SortKey, SortKind, View};

const NAME_MAX_CHARS: usize = 64;
const VERSION_MAX_CHARS: usize = 32;
const LABEL_MAX_CHARS: usize = 24;
const ID_MAX_CHARS: usize = 32;
const WIDTH_RANGE: (u16, u16) = (40, 320);
const EXTENSIONS_MAX: usize = 16;
const EXTENSION_MAX_CHARS: usize = 16;
const ENTRY_PATH_MAX_BYTES: usize = 4096;

/// Replaces what the page also never shows as it is (`MISLEADING` in `ui/src/lib/panes/format.ts`): the controls (C0, DEL
/// and C1), the soft hyphen, the invisible marks and spaces (U+061C, U+180E, U+200B to U+200F, U+2060 to U+2064, U+FEFF),
/// the line and paragraph separators and the direction overrides (U+2028 to U+202E, U+2066 to U+206F) and the tag
/// characters (U+E0000 to U+E007F).
pub(crate) fn clean(text: &str) -> String {
    text.chars().map(|c| if hostile(c) { '\u{fffd}' } else { c }).collect()
}

fn hostile(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{ad}'
                | '\u{61c}'
                | '\u{180e}'
                | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{2064}'
                | '\u{2066}'..='\u{206f}'
                | '\u{feff}'
                | '\u{e0000}'..='\u{e007f}'
        )
}

/// `^[a-z0-9][a-z0-9-]{0,31}$`.
fn valid_id(id: &str) -> bool {
    let mut chars = id.chars();
    let Some(first) = chars.next() else {
        return false;
    };

    (first.is_ascii_lowercase() || first.is_ascii_digit())
        && id.len() <= ID_MAX_CHARS
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// A name or label: not blank, within `max` characters.
fn shown(text: &str, max: usize) -> Option<String> {
    let text = clean(text);
    let length = text.chars().count();

    (length <= max && !text.trim().is_empty()).then_some(text)
}

/// The fields both kinds of plugin describe themselves with, checked.
struct Identity {
    id: String,
    name: String,
    version: String,
    label: String,
}

impl Identity {
    fn into_info(self, kind: Kind) -> Info {
        Info {
            id: self.id,
            name: self.name,
            version: self.version,
            label: self.label,
            kind,
        }
    }
}

/// The checks of the id, name, version and label, which every plugin has.
fn common(id: String, name: &str, version: &str, label: &str) -> Result<Identity, LoadError> {
    let version = clean(version);
    if version.chars().count() > VERSION_MAX_CHARS || !valid_id(&id) {
        return Err(LoadError::BadDescription);
    }

    Ok(Identity {
        id,
        name: shown(name, NAME_MAX_CHARS).ok_or(LoadError::BadDescription)?,
        version,
        label: shown(label, LABEL_MAX_CHARS).ok_or(LoadError::BadDescription)?,
    })
}

pub(crate) fn info(raw: RawInfo) -> Result<Info, LoadError> {
    if raw.head_bytes > MAX_HEAD_BYTES {
        return Err(LoadError::BadDescription);
    }

    let identity = common(raw.id, &raw.name, &raw.version, &raw.label)?;
    let sort = match raw.sort {
        RawSortKind::None => SortKind::None,
        RawSortKind::Number => SortKind::Number,
        RawSortKind::Text => SortKind::Text,
    };

    Ok(identity.into_info(Kind::Column {
        width: raw.width.clamp(WIDTH_RANGE.0, WIDTH_RANGE.1),
        head_bytes: raw.head_bytes,
        sort,
    }))
}

/// One extension: 1 to 16 characters of `a-z` and `0-9`, with `.`, `-` or `_` allowed inside (not first or last).
fn valid_extension(extension: &str) -> bool {
    let bytes = extension.as_bytes();
    let (Some(first), Some(last)) = (bytes.first(), bytes.last()) else {
        return false;
    };
    let plain = |byte: &u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();

    bytes.len() <= EXTENSION_MAX_CHARS
        && plain(first)
        && plain(last)
        && bytes
            .iter()
            .all(|byte| plain(byte) || matches!(byte, b'.' | b'-' | b'_'))
}

/// The extensions of a viewer or an archive plugin: 1 to 16 of them, each valid, none twice.
fn valid_extensions(extensions: &[String]) -> bool {
    let distinct: HashSet<&str> = extensions.iter().map(String::as_str).collect();

    (1..=EXTENSIONS_MAX).contains(&extensions.len())
        && distinct.len() == extensions.len()
        && extensions.iter().all(|extension| valid_extension(extension))
}

/// The description of a plugin that names the file endings it handles (a viewer or an archive reader): the identity
/// checks and the extensions, which `kind` makes into the kind of the plugin.
fn extension_info(
    identity: [&str; 4],
    extensions: Vec<String>,
    kind: fn(Vec<String>) -> Kind,
) -> Result<Info, LoadError> {
    if !valid_extensions(&extensions) {
        return Err(LoadError::BadDescription);
    }

    let [id, name, version, label] = identity;

    Ok(common(id.to_owned(), name, version, label)?.into_info(kind(extensions)))
}

pub(crate) fn viewer_info(raw: RawViewerInfo) -> Result<Info, LoadError> {
    let identity = [raw.id.as_str(), &raw.name, &raw.version, &raw.label];

    extension_info(identity, raw.extensions, |extensions| Kind::Viewer { extensions })
}

pub(crate) fn archive_info(raw: RawArchiveInfo) -> Result<Info, LoadError> {
    let identity = [raw.id.as_str(), &raw.name, &raw.version, &raw.label];

    extension_info(identity, raw.extensions, |extensions| Kind::Archive { extensions })
}

/// The value text must fit; the sort key must be what the declared kind says and usable, or it is dropped.
pub(crate) fn cell(raw: RawCell, sort: SortKind, limits: &Limits) -> Result<Cell, RunError> {
    let text = clean(&raw.text);
    if text.len() > limits.max_text {
        return Err(RunError::TooLong);
    }

    let key = match (sort, raw.sort) {
        (SortKind::Number, Some(RawSortKey::Number(number))) if number.is_finite() => Some(SortKey::Number(number)),
        (SortKind::Text, Some(RawSortKey::Text(key))) => {
            let key = clean(&key);
            (key.len() <= limits.max_text).then_some(SortKey::Text(key))
        }
        _ => None,
    };

    Ok(Cell { text, sort: key })
}

/// What a viewer returned: a text of at most `max_view_text` bytes, kept exactly as it came (it is shown as file content,
/// not as a name), or a picture whose sides and size are within the limits and whose pixels are as many as it says.
/// Anything else is refused, never cut or adjusted.
pub(crate) fn view(raw: RawOutput, limits: &Limits) -> Result<View, RunError> {
    match raw {
        RawOutput::Text(text) if text.len() > limits.max_view_text => Err(RunError::OutputTooBig),
        RawOutput::Text(text) => Ok(View::Text(text)),
        RawOutput::Image(image) => {
            let (width, height) = (image.width, image.height);
            if width == 0 || height == 0 {
                return Err(RunError::BadPicture);
            }

            let pixels = u64::from(width) * u64::from(height);
            if width > MAX_VIEW_SIDE || height > MAX_VIEW_SIDE || pixels > limits.max_view_pixels {
                return Err(RunError::OutputTooBig);
            }

            if image.rgba.len() as u64 != pixels * 4 {
                return Err(RunError::BadPicture);
            }

            Ok(View::Image {
                width,
                height,
                rgba: image.rgba,
            })
        }
    }
}

/// The listing of an archive: at most `max_archive_entries` entries (otherwise `TooManyEntries`), each with a path of 1 to
/// 4096 bytes and, for a file, a size within `max_archive_entry` (otherwise `BadListing`). The size of a folder is not
/// believed: it becomes 0. Paths are kept as given: whether one is safe to use is for the caller, not for this crate.
pub(crate) fn archive_entries(raw: Vec<RawEntry>, limits: &Limits) -> Result<Vec<ArchiveEntry>, RunError> {
    if raw.len() > limits.max_archive_entries {
        return Err(RunError::TooManyEntries);
    }

    raw.into_iter()
        .map(|entry| {
            let usable = (1..=ENTRY_PATH_MAX_BYTES).contains(&entry.path.len())
                && (entry.is_dir || entry.size <= limits.max_archive_entry);

            usable.then_some(ArchiveEntry {
                path: entry.path,
                dir: entry.is_dir,
                size: if entry.is_dir { 0 } else { entry.size },
                modified: entry.modified,
            })
        })
        .collect::<Option<_>>()
        .ok_or(RunError::BadListing)
}

/// What a `read` returned: at most `max_archive_entry` bytes, or `EntryTooBig`.
pub(crate) fn archive_read(raw: Option<Vec<u8>>, limits: &Limits) -> Result<Option<Vec<u8>>, RunError> {
    match raw {
        Some(data) if data.len() as u64 > limits.max_archive_entry => Err(RunError::EntryTooBig),
        other => Ok(other),
    }
}
