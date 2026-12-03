//! The messages of the clipboard protocol, all JSON in the `J` frames of the files protocol, and the `D` frames of the
//! content between them (see [`frame`](crate::files::frame)).
//!
//! The sender opens a stream and writes the [`Offer`]: the parts it will send and their sizes, which is all the receiver
//! needs to decide before any content is sent. The receiver answers with an [`Answer`]. The content follows as `D`
//! frames, exactly the sum of the sizes (the parts one after the other), and then the sender ends its half. The
//! receiver says with a [`Finish`] whether it made the content its clipboard. Anything else, at any step, ends the
//! stream and nothing is applied.
//!
//! The two flags are in the same version of the protocol: an offer without them is byte for byte what the first version
//! sent. A receiver of that version does not know them, and refuses an offer that has one as unsupported (see
//! [`is_newer`]), which the sender reports as a need to update; so a clipboard that is kept in step, or that is marked
//! as a secret, is never taken by a computer that would not know how to treat it. A receiver takes an automatic offer
//! only from a device that is accepted and kept in step (see [`ClipStore`](super::ClipStore)), and an offer that is both
//! automatic and concealed is not one any sender makes.
//!
//! ```text
//! sender   {"v":1,"parts":[{"kind":"html","size":120},{"kind":"text","size":40}]}
//!          (and `"auto":true` when the clipboard is kept in step without a command, or `"concealed":true` when the
//!          user sends a content that is marked as a secret; neither is written when false)
//! receiver {"ok":true}  or  {"refused":"notAccepted"|"tooLarge"|"unsupported"|"unavailable"}
//! sender   D D D ... FIN
//! receiver {"done":true}  or  {"failed":"badContent"|"clipboard"|"notAccepted"}
//! ```

use serde::{Deserialize, Serialize};

use super::{ClipContent, ClipOrigin, MAX_PNG_BYTES, MAX_TEXT_BYTES};

/// The version of the offer.
pub(super) const VERSION: u32 = 1;

/// The longest offer: it has at most two parts.
pub(super) const MAX_OFFER: usize = 4096;

/// The longest answer or result.
pub(super) const MAX_ANSWER: usize = 1024;

/// What a part is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Kind {
    Html,
    Text,
    Png,
    /// A part this version does not know: the offer is refused as unsupported instead of being cut off.
    #[serde(other)]
    Unknown,
}

impl Kind {
    /// The most bytes of a part of this kind.
    pub(crate) fn cap(self) -> usize {
        match self {
            Self::Html | Self::Text => MAX_TEXT_BYTES,
            Self::Png => MAX_PNG_BYTES,
            Self::Unknown => 0,
        }
    }
}

/// One part of the offer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Part {
    pub(super) kind: Kind,
    pub(super) size: u64,
}

/// What the sender has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Offer {
    pub(super) v: u32,
    pub(super) parts: Vec<Part>,
    /// The clipboard is kept in step with this device without a command, which a receiver takes only from a device it is
    /// kept in step with. Not written when false, so a manual offer is what the first version sent.
    #[serde(default, skip_serializing_if = "is_false")]
    pub(super) auto: bool,
    /// The content is marked as one that is not to be kept in a clipboard history (a password): the receiver keeps it
    /// out of it. Not written when false.
    #[serde(default, skip_serializing_if = "is_false")]
    pub(super) concealed: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// Why an offer is not taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Refusal {
    NotAccepted,
    TooLarge,
    Unsupported,
    Unavailable,
}

/// The receiver's answer to an offer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Answer {
    Ok(bool),
    Refused(Refusal),
}

/// Why the content was not made the clipboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Failure {
    BadContent,
    Clipboard,
    NotAccepted,
}

/// The receiver's last word, after the content.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Finish {
    Done(bool),
    Failed(Failure),
}

/// An offer that is of a shape and sizes this version takes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Plan {
    parts: Vec<(Kind, usize)>,
    /// How the content came, which decides who may send it and how the sink treats it.
    pub(super) origin: ClipOrigin,
}

impl Offer {
    pub(super) fn new(parts: &[(Kind, &[u8])], origin: ClipOrigin) -> Self {
        Self {
            v: VERSION,
            auto: origin == ClipOrigin::Synced,
            concealed: origin.is_concealed(),
            parts: parts
                .iter()
                .map(|(kind, bytes)| Part {
                    kind: *kind,
                    size: bytes.len() as u64,
                })
                .collect(),
        }
    }

    /// Whether this version takes the offer: it is the version and one of the four shapes (a text, formatted text,
    /// formatted text with its plain text, a picture) with every part of at least one byte, and not an automatic offer
    /// of a concealed content ([`Refusal::Unsupported`]), and no part is above its cap ([`Refusal::TooLarge`]). The sizes
    /// are only claims here: nothing is allocated for them.
    pub(super) fn plan(&self) -> Result<Plan, Refusal> {
        let kinds: Vec<Kind> = self.parts.iter().map(|part| part.kind).collect();
        let known = matches!(
            kinds.as_slice(),
            [Kind::Text] | [Kind::Html] | [Kind::Html, Kind::Text] | [Kind::Png]
        );
        if self.v != VERSION || !known || self.parts.iter().any(|part| part.size == 0) {
            return Err(Refusal::Unsupported);
        }
        // What is kept in step is never a secret: the sender does not read one for it, so a sender that says it is both
        // is not one to trust with the clipboard.
        let origin = match (self.auto, self.concealed) {
            (true, true) => return Err(Refusal::Unsupported),
            (true, false) => ClipOrigin::Synced,
            (false, concealed) => ClipOrigin::Sent { concealed },
        };

        let mut parts = Vec::with_capacity(self.parts.len());
        for part in &self.parts {
            match usize::try_from(part.size) {
                Ok(size) if size <= part.kind.cap() => parts.push((part.kind, size)),
                _ => return Err(Refusal::TooLarge),
            }
        }

        Ok(Plan { parts, origin })
    }
}

/// Whether `bytes`, JSON of an object that `error` says is not an [`Offer`], may be an offer of a newer version: its
/// version is above this one's, or it has a field this version does not know. An offer of this version that has a part
/// of the wrong type or leaves one out is not one of a newer version but a sender that does not speak the protocol.
pub(super) fn is_newer(bytes: &[u8], error: &serde_json::Error) -> bool {
    let above = serde_json::from_slice::<serde_json::Value>(bytes)
        .ok()
        .and_then(|offer| offer.get("v").and_then(serde_json::Value::as_u64))
        .is_some_and(|version| version > u64::from(VERSION));

    above || error.to_string().starts_with("unknown field")
}

impl Plan {
    /// The bytes of all the parts together, which is exactly what the sender sends.
    pub(super) fn total(&self) -> usize {
        self.parts.iter().map(|(_, size)| size).sum()
    }

    /// Cuts the bytes that came into the parts, and takes the control characters out of the text (see [`clean`]). `None`
    /// when a text part is not valid UTF-8, or has nothing left once cleaned.
    pub(super) fn assemble(&self, mut bytes: Vec<u8>) -> Option<ClipContent> {
        match self.parts.as_slice() {
            [(Kind::Png, _)] => Some(ClipContent::Png(bytes)),
            [(Kind::Text, _)] => text(bytes).map(ClipContent::Text),
            [(Kind::Html, _)] => text(bytes).map(|html| ClipContent::Html { html, alt: None }),
            [(Kind::Html, html_size), (Kind::Text, _)] => {
                let alt = clean(String::from_utf8(bytes.split_off(*html_size)).ok()?);

                Some(ClipContent::Html {
                    html: text(bytes)?,
                    // A plain text that is nothing once cleaned is left out, as the sender leaves out an empty one.
                    alt: Some(alt).filter(|alt| !alt.is_empty()),
                })
            }
            _ => None,
        }
    }
}

/// The text of `bytes`, cleaned; `None` when they are not UTF-8 or nothing is left.
fn text(bytes: Vec<u8>) -> Option<String> {
    Some(clean(String::from_utf8(bytes).ok()?)).filter(|text| !text.is_empty())
}

/// `text` without its control characters (the C0 and C1 controls and DEL) except tab, line feed and carriage return.
///
/// What arrives is put on the clipboard of the user without a look, and the next thing that pastes it may be a terminal,
/// where an escape sequence in it is not text: a `ESC [201~` in a text ends the bracketed paste the terminal wraps around
/// it, and what follows is typed as commands; the 8-bit C1 forms (U+009B is `ESC [`) do the same in a terminal that reads
/// them. A text has no need of them. The formatted text is cleaned too: markup has no need of them either, and a program
/// that turns it into plain text would pass them on.
fn clean(text: String) -> String {
    let strip = |c: char| c.is_control() && !matches!(c, '\t' | '\n' | '\r');
    if !text.chars().any(strip) {
        return text;
    }

    text.chars().filter(|c| !strip(*c)).collect()
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use serde_json::json;

    use super::*;

    fn offer(value: serde_json::Value) -> Result<Offer, serde_json::Error> {
        serde_json::from_value(value)
    }

    #[test]
    fn the_four_shapes_are_planned_with_their_total() {
        for (parts, total) in [
            (json!([{"kind": "text", "size": 5}]), 5),
            (json!([{"kind": "html", "size": 7}]), 7),
            (json!([{"kind": "html", "size": 7}, {"kind": "text", "size": 3}]), 10),
            (json!([{"kind": "png", "size": 1}]), 1),
        ] {
            let plan = offer(json!({"v": 1, "parts": parts})).unwrap().plan().unwrap();

            assert_eq!(plan.total(), total, "{parts}");
        }
    }

    #[test]
    fn other_shapes_versions_kinds_and_empty_parts_are_unsupported() {
        for wire in [
            json!({"v": 2, "parts": [{"kind": "text", "size": 5}]}),
            json!({"v": 1, "parts": []}),
            json!({"v": 1, "parts": [{"kind": "text", "size": 0}]}),
            json!({"v": 1, "parts": [{"kind": "text", "size": 1}, {"kind": "html", "size": 1}]}),
            json!({"v": 1, "parts": [{"kind": "html", "size": 1}, {"kind": "text", "size": 1}, {"kind": "text", "size": 1}]}),
            json!({"v": 1, "parts": [{"kind": "png", "size": 1}, {"kind": "text", "size": 1}]}),
            json!({"v": 1, "parts": [{"kind": "files", "size": 1}]}),
        ] {
            assert_eq!(offer(wire.clone()).unwrap().plan(), Err(Refusal::Unsupported), "{wire}");
        }
    }

    #[test]
    fn a_part_above_its_cap_is_too_large_and_one_at_it_is_not() {
        let at = |kind: &str, size: usize| offer(json!({"v": 1, "parts": [{"kind": kind, "size": size}]})).unwrap();

        assert!(at("text", MAX_TEXT_BYTES).plan().is_ok());
        assert_eq!(at("text", MAX_TEXT_BYTES + 1).plan(), Err(Refusal::TooLarge));
        assert_eq!(at("html", MAX_TEXT_BYTES + 1).plan(), Err(Refusal::TooLarge));
        assert!(at("png", MAX_PNG_BYTES).plan().is_ok());
        assert_eq!(at("png", MAX_PNG_BYTES + 1).plan(), Err(Refusal::TooLarge));
    }

    #[test]
    fn an_offer_with_a_field_it_does_not_know_does_not_parse() {
        assert!(offer(json!({"v": 1, "parts": [{"kind": "text", "size": 1}], "extra": 1})).is_err());
        assert!(offer(json!({"v": 1, "parts": [{"kind": "text", "size": 1, "extra": 1}]})).is_err());
        assert!(offer(json!({"v": 1, "parts": [{"kind": "text", "size": -1}]})).is_err());
    }

    #[test]
    fn the_parts_are_cut_from_the_bytes_and_text_must_be_utf8() {
        let both = offer(json!({"v": 1, "parts": [{"kind": "html", "size": 3}, {"kind": "text", "size": 2}]}))
            .unwrap()
            .plan()
            .unwrap();

        assert_eq!(
            both.assemble(b"<b>hi".to_vec()),
            Some(ClipContent::Html {
                html: "<b>".to_owned(),
                alt: Some("hi".to_owned())
            })
        );
        assert_eq!(both.assemble(vec![b'a', b'b', b'c', 0xff, 0xfe]), None);
    }

    #[test]
    fn control_characters_are_taken_out_of_the_text_but_tab_and_line_ends_stay() {
        let single = |kind: &str, size: usize| {
            offer(json!({"v": 1, "parts": [{"kind": kind, "size": size}]}))
                .unwrap()
                .plan()
                .unwrap()
        };
        let dirty = "a\u{1b}[201~b\u{9b}c\u{0}\u{7f}\td\ne\rf\u{85}";
        let plain = "a[201~bc\td\ne\rf";

        assert_eq!(
            single("text", dirty.len()).assemble(dirty.as_bytes().to_vec()),
            Some(ClipContent::Text(plain.to_owned()))
        );
        assert_eq!(
            single("html", dirty.len()).assemble(dirty.as_bytes().to_vec()),
            Some(ClipContent::Html {
                html: plain.to_owned(),
                alt: None
            })
        );
        let html = "<b>\u{1b}x</b>";
        let bytes = [html.as_bytes(), dirty.as_bytes()].concat();
        let both = offer(
            json!({"v": 1, "parts": [{"kind": "html", "size": html.len()}, {"kind": "text", "size": dirty.len()}]}),
        )
        .unwrap()
        .plan()
        .unwrap();
        assert_eq!(
            both.assemble(bytes),
            Some(ClipContent::Html {
                html: "<b>x</b>".to_owned(),
                alt: Some(plain.to_owned())
            })
        );
    }

    #[test]
    fn a_text_of_nothing_but_control_characters_is_not_content() {
        let plan = offer(json!({"v": 1, "parts": [{"kind": "text", "size": 3}]}))
            .unwrap()
            .plan()
            .unwrap();

        assert_eq!(plan.assemble(b"\x1b\x00\x07".to_vec()), None);
    }

    #[test]
    fn a_manual_offer_has_no_auto_field_on_the_wire() {
        let parts: [(Kind, &[u8]); 2] = [(Kind::Html, b"<b>"), (Kind::Text, b"hi")];

        let manual = serde_json::to_value(Offer::new(&parts, ClipOrigin::Sent { concealed: false })).unwrap();

        assert_eq!(
            manual,
            json!({"v": 1, "parts": [{"kind": "html", "size": 3}, {"kind": "text", "size": 2}]})
        );
        assert_eq!(
            serde_json::to_string(&Offer::new(&parts, ClipOrigin::Sent { concealed: false })).unwrap(),
            r#"{"v":1,"parts":[{"kind":"html","size":3},{"kind":"text","size":2}]}"#
        );
    }

    #[test]
    fn an_auto_offer_round_trips() {
        let parts: [(Kind, &[u8]); 1] = [(Kind::Text, b"hello")];

        for (origin, wire) in [
            (
                ClipOrigin::Synced,
                json!({"v": 1, "parts": [{"kind": "text", "size": 5}], "auto": true}),
            ),
            (
                ClipOrigin::Sent { concealed: true },
                json!({"v": 1, "parts": [{"kind": "text", "size": 5}], "concealed": true}),
            ),
        ] {
            let sent = Offer::new(&parts, origin);

            assert_eq!(serde_json::to_value(&sent).unwrap(), wire);
            let received = offer(wire).unwrap();
            assert_eq!(received, sent);
            assert_eq!(received.plan().unwrap().origin, origin);
        }
    }

    #[test]
    fn an_offer_that_is_both_automatic_and_concealed_is_unsupported() {
        let wire = json!({"v": 1, "parts": [{"kind": "text", "size": 5}], "auto": true, "concealed": true});

        assert_eq!(offer(wire).unwrap().plan(), Err(Refusal::Unsupported));
    }

    #[test]
    fn an_auto_offer_is_unsupported_by_a_part_one_receiver() {
        /// The offer of the first version: it has the two fields and no others.
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        #[allow(dead_code)]
        struct PartOne {
            v: u32,
            parts: Vec<Part>,
        }
        let parts: [(Kind, &[u8]); 1] = [(Kind::Text, b"hello")];

        for origin in [ClipOrigin::Synced, ClipOrigin::Sent { concealed: true }] {
            let bytes = serde_json::to_vec(&Offer::new(&parts, origin)).unwrap();

            let error = serde_json::from_slice::<PartOne>(&bytes)
                .err()
                .expect("it must not parse");

            assert!(is_newer(&bytes, &error), "{origin:?}: {error}");
        }
        let manual = serde_json::to_vec(&Offer::new(&parts, ClipOrigin::Sent { concealed: false })).unwrap();
        assert!(serde_json::from_slice::<PartOne>(&manual).is_ok());
    }

    #[test]
    fn the_answers_have_the_words_of_the_wire() {
        assert_eq!(serde_json::to_value(Answer::Ok(true)).unwrap(), json!({"ok": true}));
        assert_eq!(
            serde_json::to_value(Answer::Refused(Refusal::NotAccepted)).unwrap(),
            json!({"refused": "notAccepted"})
        );
        assert_eq!(serde_json::to_value(Finish::Done(true)).unwrap(), json!({"done": true}));
        assert_eq!(
            serde_json::to_value(Finish::Failed(Failure::BadContent)).unwrap(),
            json!({"failed": "badContent"})
        );
    }
}
