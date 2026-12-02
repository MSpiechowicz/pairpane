//! The token of an upload that can be taken up again: 128 random bits, told to the device that makes the upload and asked for
//! again by it after a lost connection.
//!
//! A token only has a meaning together with the device that was given it (see [`Parked`](super::parked::Parked)), so a
//! token that another device learns opens nothing. It goes over the wire as 32 lowercase hexadecimal digits, and it is never
//! written to a log: its `Debug` shows nothing of it.

use std::fmt;

use serde::de::Visitor;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::proto::WireError;

/// The bytes of a token.
const LEN: usize = 16;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct Token([u8; LEN]);

impl Token {
    /// A new token from the random generator of the system.
    pub(super) fn random() -> Result<Self, WireError> {
        let mut bytes = [0u8; LEN];
        getrandom::fill(&mut bytes).map_err(|_| WireError::Other)?;

        Ok(Self(bytes))
    }

    fn to_hex(self) -> String {
        const DIGITS: &[u8; 16] = b"0123456789abcdef";

        let mut text = String::with_capacity(LEN * 2);
        for byte in self.0 {
            text.push(char::from(DIGITS[usize::from(byte >> 4)]));
            text.push(char::from(DIGITS[usize::from(byte & 15)]));
        }

        text
    }

    /// The token a text of 32 digits (lowercase) says, `None` for any other text.
    fn from_hex(text: &str) -> Option<Self> {
        if text.len() != LEN * 2 {
            return None;
        }

        let mut bytes = [0u8; LEN];
        for (byte, pair) in bytes.iter_mut().zip(text.as_bytes().chunks(2)) {
            *byte = (digit(pair[0])? << 4) | digit(pair[1])?;
        }

        Some(Self(bytes))
    }
}

fn digit(ascii: u8) -> Option<u8> {
    match ascii {
        b'0'..=b'9' => Some(ascii - b'0'),
        b'a'..=b'f' => Some(ascii - b'a' + 10),
        _ => None,
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Token(..)")
    }
}

impl Serialize for Token {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_hex())
    }
}

impl<'de> Deserialize<'de> for Token {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Digits;

        impl Visitor<'_> for Digits {
            type Value = Token;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a token of 32 hexadecimal digits")
            }

            fn visit_str<E: serde::de::Error>(self, text: &str) -> Result<Token, E> {
                Token::from_hex(text).ok_or_else(|| E::custom("not a token"))
            }
        }

        deserializer.deserialize_str(Digits)
    }
}

#[cfg(test)]
mod tests {
    use super::Token;

    #[test]
    fn a_token_goes_through_its_text_and_only_a_whole_lowercase_text_is_one() {
        let token = Token::random().unwrap();
        let text = serde_json::to_string(&token).unwrap();

        assert_eq!(text.len(), 34);
        assert_eq!(serde_json::from_str::<Token>(&text).unwrap(), token);
        assert!(serde_json::from_str::<Token>("\"00ff\"").is_err());
        assert!(serde_json::from_str::<Token>(&format!("\"{}\"", "A".repeat(32))).is_err());
        assert!(serde_json::from_str::<Token>(&format!("\"{}\"", "g".repeat(32))).is_err());
        assert_ne!(Token::random().unwrap(), token);
        assert_eq!(format!("{token:?}"), "Token(..)");
    }
}
