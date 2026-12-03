use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// What kind of thing a clipboard sent between two devices holds, as the toast that tells of it names it. The content
/// itself never goes to the webview.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum ClipKind {
    /// Plain text.
    Text,
    /// Text with formatting (HTML, with its plain text beside it when there is one).
    RichText,
    /// A picture.
    Image,
}

/// What `clip_subscribe` delivers: a clipboard that a paired device sent and that this computer has put on its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
#[ts(export)]
pub enum ClipEvent {
    /// A paired device's clipboard was received and is now this computer's clipboard.
    Received {
        /// The name of the device that sent it.
        device: String,
        /// What it holds.
        content: ClipKind,
    },
}

/// The answer of `clip_send`: what the clipboard held, which is what the other device now has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ClipSent {
    /// What was sent.
    pub content: ClipKind,
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use serde_json::json;

    use super::*;

    #[test]
    fn the_kinds_are_camel_case_words() {
        let wire: Vec<_> = [ClipKind::Text, ClipKind::RichText, ClipKind::Image]
            .into_iter()
            .map(|kind| serde_json::to_value(kind).expect("serializable"))
            .collect();

        assert_eq!(wire, [json!("text"), json!("richText"), json!("image")]);
    }

    #[test]
    fn a_received_event_is_tagged_by_kind_and_names_the_device_and_the_content() {
        let event = ClipEvent::Received {
            device: "Laptop".to_owned(),
            content: ClipKind::RichText,
        };

        assert_eq!(
            serde_json::to_value(event).expect("serializable"),
            json!({ "kind": "received", "device": "Laptop", "content": "richText" })
        );
    }

    #[test]
    fn a_sent_answer_names_the_content() {
        let sent = ClipSent {
            content: ClipKind::Image,
        };

        assert_eq!(
            serde_json::to_value(sent).expect("serializable"),
            json!({ "content": "image" })
        );
    }
}
