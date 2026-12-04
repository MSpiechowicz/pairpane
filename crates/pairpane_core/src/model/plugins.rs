use serde::{Deserialize, Serialize};
use ts_rs::TS;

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
    /// The title of the column the plugin adds.
    pub label: String,
    /// The width the column starts with, in pixels.
    pub width: u16,
    /// How many bytes of the start of each file the plugin reads. Zero: it reads only the name and the size.
    pub head_bytes: u32,
    pub sort: PluginSortKind,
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
