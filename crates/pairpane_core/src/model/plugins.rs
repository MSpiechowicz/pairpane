use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::ViewOpened;

/// A plugin the user turned on: its id and the hash of the file that was turned on. The hash is part of the choice, so a
/// file that changed afterwards is a different plugin that is off until it is turned on again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PluginRef {
    /// The id the plugin gives itself: lowercase letters, digits and dashes, 1 to 32 characters.
    pub id: String,
    /// The SHA-256 of the plugin file as 64 lowercase hex digits.
    pub hash: String,
}

/// What a plugin sorts its column by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum PluginSortKind {
    /// The column cannot be sorted.
    None,
    /// By a number the plugin gives for each file.
    Number,
    /// By a text the plugin gives for each file.
    Text,
}

/// What a plugin adds to the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum PluginKind {
    /// A column of the detailed view.
    Column,
    /// A view of the files the plugin declares extensions for, in the viewer and in Quick View.
    Viewer,
    /// An archive format: the files the plugin declares extensions for open as read-only archives.
    Archive,
}

/// One plugin file of the plugins folder, as the settings page lists it. Only fixed words and what the plugin says about
/// itself are here, never a path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PluginInfo {
    /// The id the plugin gives itself. Empty when the file could not be read as a plugin (see `problem`).
    pub id: String,
    /// The SHA-256 of the file as 64 lowercase hex digits. Empty for a file that was too big to be read.
    pub hash: String,
    /// The name of the file in the plugins folder: one plain name.
    pub file: String,
    pub name: String,
    pub version: String,
    /// What the plugin adds. Absent for a file that could not be read as a plugin (see `problem`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub kind: Option<PluginKind>,
    /// The title of the column, or the name of the view, the plugin adds.
    pub label: String,
    /// The width the column starts with, in pixels. Zero for a viewer.
    pub width: u16,
    /// How many bytes of the start of each file the plugin reads. Zero: it reads only the name and the size, or it is a
    /// viewer (which reads the whole file it shows).
    pub head_bytes: u32,
    /// What the column sorts by. `none` for a viewer.
    pub sort: PluginSortKind,
    /// The extensions a viewer shows, lowercase and without the dot (`png`, `tar.gz`). Empty for a column.
    pub extensions: Vec<String>,
    /// Why the plugin cannot be turned on, as a fixed text. Absent for one that can.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub problem: Option<String>,
}

/// The plugins folder as the settings page shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PluginList {
    /// Whether plugins can run on this system at all. `false`: the files are listed, none can be turned on.
    pub available: bool,
    /// The plugin files in the order of their file names.
    pub plugins: Vec<PluginInfo>,
    /// Something the list is missing or cut short by, as a fixed text. Absent when the list is whole.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub note: Option<String>,
}

/// What a plugin sorts one file by. It matches the kind the plugin declared: a number for `number`, a text for `text`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(untagged)]
#[ts(export)]
pub enum PluginSortKey {
    Number(f64),
    Text(String),
}

/// What a plugin shows for one file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PluginCell {
    /// The text of the cell, at most 256 bytes.
    pub text: String,
    /// What the column sorts this file by. Absent: the file sorts last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub sort: Option<PluginSortKey>,
}

/// The answer for one file: what the plugin shows, or why it shows nothing, as a fixed text. A file the plugin has no
/// value for, or that cannot be read, is no outcome at all (`null`) and not a problem.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(untagged)]
#[ts(export)]
pub enum PluginOutcome {
    Value(PluginCell),
    Problem { problem: String },
}

/// What a viewer plugin made of a file: a text or a picture, held by a new viewer session (`opened`) that is the
/// plugin's output and is read like any file. The session is closed with the session of the file it was made from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
#[ts(export)]
pub enum PluginView {
    /// A text: the session holds its bytes as UTF-8 and is shown like a text file.
    Text { opened: ViewOpened },
    /// A picture: the session holds the decoded wire format (the width and the height as `u32` little endian, then
    /// `width * height * 4` bytes of RGBA, rows tightly packed), the same as a decoded HEIC picture.
    Image {
        opened: ViewOpened,
        width: u32,
        height: u32,
    },
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use serde_json::json;

    use super::super::ViewKind;
    use super::*;

    fn info(kind: Option<PluginKind>, extensions: &[&str]) -> PluginInfo {
        PluginInfo {
            id: "a".to_owned(),
            hash: "0".repeat(64),
            file: "a.wasm".to_owned(),
            name: "A".to_owned(),
            version: "1".to_owned(),
            kind,
            label: "A".to_owned(),
            width: 0,
            head_bytes: 0,
            sort: PluginSortKind::None,
            extensions: extensions.iter().map(|extension| (*extension).to_owned()).collect(),
            problem: None,
        }
    }

    fn opened() -> ViewOpened {
        ViewOpened {
            session: 3,
            name: "out".to_owned(),
            size: 12,
            modified: None,
            kind: ViewKind::Text,
            encoding: "UTF-8".to_owned(),
        }
    }

    #[test]
    fn the_kinds_are_the_words_of_the_page() {
        let wire: Vec<_> = [PluginKind::Column, PluginKind::Viewer, PluginKind::Archive]
            .into_iter()
            .map(|kind| serde_json::to_value(kind).expect("serializable"))
            .collect();

        assert_eq!(wire, [json!("column"), json!("viewer"), json!("archive")]);
    }

    #[test]
    fn a_viewer_is_listed_with_its_kind_and_extensions() {
        let wire = serde_json::to_value(info(Some(PluginKind::Viewer), &["png", "tar.gz"])).expect("serializable");

        assert_eq!(wire["kind"], json!("viewer"));
        assert_eq!(wire["extensions"], json!(["png", "tar.gz"]));
        assert_eq!(wire["headBytes"], json!(0));
    }

    #[test]
    fn a_file_that_is_not_described_has_no_kind_on_the_wire() {
        let wire = serde_json::to_value(info(None, &[])).expect("serializable");

        assert!(wire.get("kind").is_none(), "{wire}");
        assert_eq!(wire["extensions"], json!([]));

        let back: PluginInfo = serde_json::from_value(wire).expect("deserializable");
        assert_eq!(back.kind, None);
    }

    #[test]
    fn a_text_view_is_tagged_by_kind_and_holds_its_session() {
        let wire = serde_json::to_value(PluginView::Text { opened: opened() }).expect("serializable");

        assert_eq!(
            wire,
            json!({
                "kind": "text",
                "opened": {
                    "session": 3, "name": "out", "size": 12, "modified": null, "kind": { "kind": "text" },
                    "encoding": "UTF-8"
                }
            })
        );
    }

    #[test]
    fn an_image_view_holds_its_session_and_its_size() {
        let view = PluginView::Image {
            opened: opened(),
            width: 4,
            height: 2,
        };

        let wire = serde_json::to_value(&view).expect("serializable");

        assert_eq!(wire["kind"], json!("image"));
        assert_eq!(wire["opened"]["session"], json!(3));
        assert_eq!(wire["width"], json!(4));
        assert_eq!(wire["height"], json!(2));
        assert_eq!(
            serde_json::from_value::<PluginView>(wire).expect("deserializable"),
            view
        );
    }
}
