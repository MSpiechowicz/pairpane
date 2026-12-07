use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Where a program offered for "Open with" comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum OpenSource {
    /// An installed application that lists the file's type (a `.desktop` file on Linux).
    App,
    /// A program of an `open` rule of the settings.
    Rule,
}

/// One program "Open with" offers for a file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct OpenChoice {
    /// A name of this list: `file_open_with` takes it back to start the program. It is good until the next list.
    pub id: String,
    /// What the user sees: the application's name, or the program of a rule.
    pub name: String,
    pub program: String,
    /// The arguments, `{file}` standing for the file.
    pub args: Vec<String>,
    pub source: OpenSource,
    /// The application the system opens this type with. At most one, and it is first.
    pub default: bool,
}

/// The program `file_open_with` starts: one of the last list (by `id`), or one typed in ("Other").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(untagged)]
#[ts(export)]
pub enum OpenWithChoice {
    Listed { id: String },
    Typed { program: String, args: Vec<String> },
}
