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

/// What `clip_subscribe` delivers: a clipboard that a paired device sent and that this computer has put on its own, and
/// the questions the clipboard being kept in step asks the user (a large item is not sent before they say so).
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
    /// The clipboard now holds something too large to be sent by itself to the devices it is kept in step with, and
    /// the user is asked whether to send it. It stays asked until it is answered or [`ClipEvent::AskGone`] says it is
    /// no longer on the clipboard. Nothing of the content is in it.
    Asking {
        /// Names this question, so the answer and its end are matched to it.
        #[ts(type = "number")]
        id: u64,
        /// What the clipboard holds.
        content: ClipKind,
        /// How large it is, in bytes.
        #[ts(type = "number")]
        bytes: u64,
        /// The names of the devices it would go to.
        devices: Vec<String>,
    },
    /// The question with that id is moot: the clipboard changed, or it was answered, or the devices are no longer kept
    /// in step.
    AskGone {
        /// The question that ended.
        #[ts(type = "number")]
        id: u64,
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
    fn an_asking_event_names_the_content_its_size_and_the_devices_and_never_the_content() {
        let event = ClipEvent::Asking {
            id: 1_700_000_000_123,
            content: ClipKind::Image,
            bytes: 12_000_000,
            devices: vec!["Laptop".to_owned(), "Tablet".to_owned()],
        };

        assert_eq!(
            serde_json::to_value(event).expect("serializable"),
            json!({
                "kind": "asking",
                "id": 1_700_000_000_123_u64,
                "content": "image",
                "bytes": 12_000_000,
                "devices": ["Laptop", "Tablet"]
            })
        );
    }

    #[test]
    fn an_ask_gone_event_names_the_question() {
        assert_eq!(
            serde_json::to_value(ClipEvent::AskGone { id: 7 }).expect("serializable"),
            json!({ "kind": "askGone", "id": 7 })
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
