//! Checks of everything a plugin says. A plugin is untrusted: its words reach the Settings page and the file list, so they
//! are checked against fixed rules and never passed on as they came.
//!
//! Control characters, invisible characters and the Unicode direction overrides (which can make one text read as another)
//! are replaced by U+FFFD. Texts that are too long are refused, never cut: a cut text would be a value the plugin did not give.

use crate::bindings::{Cell as RawCell, Info as RawInfo, SortKey as RawSortKey, SortKind as RawSortKind};
use crate::error::{LoadError, RunError};
use crate::types::{Cell, Info, Limits, MAX_HEAD_BYTES, SortKey, SortKind};

const NAME_MAX_CHARS: usize = 64;
const VERSION_MAX_CHARS: usize = 32;
const LABEL_MAX_CHARS: usize = 24;
const ID_MAX_CHARS: usize = 32;
const WIDTH_RANGE: (u16, u16) = (40, 320);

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

pub(crate) fn info(raw: RawInfo) -> Result<Info, LoadError> {
    let version = clean(&raw.version);
    if version.chars().count() > VERSION_MAX_CHARS || raw.head_bytes > MAX_HEAD_BYTES || !valid_id(&raw.id) {
        return Err(LoadError::BadDescription);
    }

    let name = shown(&raw.name, NAME_MAX_CHARS).ok_or(LoadError::BadDescription)?;
    let label = shown(&raw.label, LABEL_MAX_CHARS).ok_or(LoadError::BadDescription)?;

    Ok(Info {
        id: raw.id,
        name,
        version,
        label,
        width: raw.width.clamp(WIDTH_RANGE.0, WIDTH_RANGE.1),
        head_bytes: raw.head_bytes,
        sort: match raw.sort {
            RawSortKind::None => SortKind::None,
            RawSortKind::Number => SortKind::Number,
            RawSortKind::Text => SortKind::Text,
        },
    })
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
