//! A picture of the clipboard as the PNG that is sent. The pixels are the clipboard's own (this computer's), so they are
//! encoded here, in the app, with the `png` crate: fast compression, because a screenshot is large and the user is
//! waiting. The other direction, a PNG that came from a device, is never decoded here but in the helper process (see
//! `pairpane_core::view::thumb::decode_png_full`).

use pairpane_core::model::ClipKind;
use pairpane_core::view::thumb::{MAX_FULL_BYTES, MAX_FULL_SIDE, Picture};
use pairpane_link::ClipContent;
use png::{BitDepth, ColorType, Compression, Encoder};

use super::read::Taken;

/// Why a picture was not encoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unencoded {
    /// The picture has no pixels, or its pixels are not as many as its sides say.
    Invalid,
    /// The picture is larger than the one that can be sent: a side over 16384 pixels or over 256 MiB of pixels, which is
    /// what the receiver decodes at the most.
    TooLarge,
}

/// The PNG of `picture`.
pub fn encode_png(picture: &Picture) -> Result<Vec<u8>, Unencoded> {
    let (width, height) = (picture.width, picture.height);
    if width == 0 || height == 0 {
        return Err(Unencoded::Invalid);
    }

    let pixels = u64::from(width) * u64::from(height) * 4;
    if width > MAX_FULL_SIDE || height > MAX_FULL_SIDE || pixels > MAX_FULL_BYTES {
        return Err(Unencoded::TooLarge);
    }
    if u64::try_from(picture.rgba.len()) != Ok(pixels) {
        return Err(Unencoded::Invalid);
    }

    // Grows with what is written: nothing is reserved for a size that is only claimed.
    let mut out = Vec::new();
    let mut encoder = Encoder::new(&mut out, width, height);
    encoder.set_color(ColorType::Rgba);
    encoder.set_depth(BitDepth::Eight);
    encoder.set_compression(Compression::Fast);

    let mut writer = encoder.write_header().map_err(|_| Unencoded::Invalid)?;
    writer.write_image_data(&picture.rgba).map_err(|_| Unencoded::Invalid)?;
    writer.finish().map_err(|_| Unencoded::Invalid)?;

    Ok(out)
}

/// What `taken` is sent as, and what kind of thing it is: text and formatted text as they are, a picture as its PNG.
pub fn content_of(taken: Taken) -> Result<(ClipContent, ClipKind), Unencoded> {
    match taken {
        Taken::Text(text) => Ok((ClipContent::Text(text), ClipKind::Text)),
        Taken::Html { html, alt } => Ok((ClipContent::Html { html, alt }, ClipKind::RichText)),
        Taken::Image(picture) => Ok((ClipContent::Png(encode_png(&picture)?), ClipKind::Image)),
    }
}

/// How many bytes `content` is, as the limits of the sync count them: the text and the formatted text together, or the PNG.
pub fn bytes_of(content: &ClipContent) -> u64 {
    let bytes = match content {
        ClipContent::Text(text) => text.len(),
        ClipContent::Html { html, alt } => html.len() + alt.as_ref().map_or(0, String::len),
        ClipContent::Png(png) => png.len(),
    };

    u64::try_from(bytes).unwrap_or(u64::MAX)
}
