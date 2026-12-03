//! A PNG decoded at its full size, for the clipboard: the one picture the app has to hold whole (a thumbnail is shrunk
//! in the helper, this is not), and, as every picture, never decoded in the app's own process.
//!
//! A picture a paired device sends is as untrusted as a file of a folder. [`decode_png_full`] hands its bytes to the
//! thumbnail helper (the app's executable started with [`CHILD_ARG`](super::CHILD_ARG) and [`FULL_ARG`] where a thumbnail
//! has its side), which has the confinement, the deadline, the cancel flag and the framing of the answer the thumbnails
//! have (see the module of `thumb` and `child.rs`) and does the one thing differently: it does not shrink. Only PNG is
//! taken; the clipboard of a device is sent as PNG, and the other formats are not decoded for it.
//!
//! The caps are the ones of the helper, with a side of their own: the file is at most `MAX_IMAGE_BYTES` (64 MiB), no side
//! is over [`MAX_FULL_SIDE`] and the RGBA pixels are at most [`MAX_FULL_BYTES`] (256 MiB, which are 64 megapixels). The
//! helper holds itself to them before it allocates (the decoder reports the size from the header, and the limits of the
//! `image` crate refuse the sides), and the parent holds the answer to them again: the helper is not trusted. The
//! memory of the helper is the room of the thumbnails (1.5 GiB on Linux and Windows): the input, the decoded picture
//! (a high bit depth counts at its own size, so at most 256 MiB too), the RGBA picture made of it and the answer, which
//! is a copy of that with the 8-byte header, are together a little over 800 MiB.
//!
//! The pixels are the ones of the file: a palette, a grey scale or 16 bits a channel become 8-bit RGBA, not premultiplied;
//! no colour profile, no gamma and no orientation is applied.

use std::io::{self, Cursor, Read, Write};
use std::path::Path;
use std::sync::atomic::AtomicBool;

use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader};

use crate::view::heic::process::serve;
use crate::view::heic::{HEADER, too_big, undecodable};
use crate::view::{MAX_IMAGE_BYTES, refusal};

use super::child::{MAX_DECODED_BYTES, decoding, limits_within};
use super::format::{Format, frame};
use super::{CHILD_ARG, run_helper};

/// The second argument (after [`CHILD_ARG`](super::CHILD_ARG)) with which the helper is told to decode one PNG at its full
/// size, where it is otherwise given the side of a thumbnail.
pub const FULL_ARG: &str = "full";

/// The most a side of the picture may be, in pixels.
pub const MAX_FULL_SIDE: u32 = 16_384;

/// The most the RGBA pixels may be, in bytes: 64 megapixels, which is as much as the viewer decodes.
pub const MAX_FULL_BYTES: u64 = 256 * 1024 * 1024;

/// A picture decoded at its full size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    /// `width * height * 4` bytes: RGBA, not premultiplied, rows tightly packed.
    pub rgba: Vec<u8>,
}

/// The picture of the PNG file `bytes`, decoded by the helper `program` (the app itself) at its full size.
///
/// Fails with `Unsupported` when `bytes` are not a PNG (by their first bytes; no helper is started), `InvalidInput` when
/// the file or the picture is over the caps (see the module), `InvalidData` when it cannot be decoded (the helper
/// crashing or answering wrongly included) and `Interrupted` when `cancel` is raised (the helper is then stopped). An error
/// of the system (the helper could not be started) is not one of ours and holds no text for a page.
pub fn decode_png_full(bytes: Vec<u8>, cancel: &AtomicBool, program: &Path) -> io::Result<Picture> {
    if Format::detect(&bytes) != Some(Format::Png) {
        return Err(not_a_png());
    }
    if bytes.len() as u64 > MAX_IMAGE_BYTES {
        return Err(too_big());
    }

    let answer = run_helper(program, &[CHILD_ARG, FULL_ARG], bytes, cancel, MAX_FULL_SIDE).map_err(|error| {
        // The status for "not a picture of this helper's" is the helper's own word for a file that is not a PNG.
        if error.kind() == io::ErrorKind::Unsupported {
            return not_a_png();
        }

        error
    })?;

    unframe(answer)
}

/// The picture of an answer (the header and the RGBA pixels) that the helper gave, which is believed only as far as it
/// is checked: both sides in `1..=`[`MAX_FULL_SIDE`], the pixels within [`MAX_FULL_BYTES`] and exactly as many as the
/// sides say. The header is taken off in place; the pixels are never copied.
pub(super) fn unframe(mut answer: Vec<u8>) -> io::Result<Picture> {
    let header: [u8; HEADER] = answer
        .get(..HEADER)
        .and_then(|header| header.try_into().ok())
        .ok_or_else(undecodable)?;
    let width = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
    let height = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);

    if width == 0 || height == 0 || width > MAX_FULL_SIDE || height > MAX_FULL_SIDE {
        return Err(undecodable());
    }

    let pixels = u64::from(width) * u64::from(height) * 4;
    if pixels > MAX_FULL_BYTES || pixels != (answer.len() - HEADER) as u64 {
        return Err(undecodable());
    }

    answer.drain(..HEADER);

    Ok(Picture {
        width,
        height,
        rgba: answer,
    })
}

/// The work of the child for [`FULL_ARG`]: the file from `input`, the answer to `output` (`serve` of the thumbnails).
pub(super) fn run_child(input: impl Read, output: impl Write) -> i32 {
    serve(input, output, picture)
}

/// The answer for the PNG in `bytes`: the header and the RGBA pixels at the size of the file. `Unsupported` when it is not
/// a PNG, `InvalidInput` when it is too big (before anything is allocated for it), `InvalidData` when it cannot be decoded.
pub(super) fn picture(bytes: &[u8]) -> io::Result<Vec<u8>> {
    if Format::detect(bytes) != Some(Format::Png) {
        return Err(not_a_png());
    }

    let mut reader = ImageReader::with_format(Cursor::new(bytes), ImageFormat::Png);
    reader.limits(limits_within(MAX_FULL_SIDE));
    let decoder = reader.into_decoder().map_err(decoding)?;

    // The size is known from the header: nothing is allocated for a picture over a cap. The picture as the file has it
    // (16 bits a channel are twice the bytes of 8) is held to the cap too, so what the decoder makes is bounded by it.
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 {
        return Err(undecodable());
    }
    if width > MAX_FULL_SIDE
        || height > MAX_FULL_SIDE
        || u64::from(width) * u64::from(height) * 4 > MAX_FULL_BYTES
        || decoder.total_bytes() > MAX_DECODED_BYTES
    {
        return Err(too_big());
    }

    let image = DynamicImage::from_decoder(decoder).map_err(decoding)?;
    let rgba = image.into_rgba8();

    Ok(frame(rgba.width(), rgba.height(), rgba.as_raw()))
}

/// The error for bytes that are not a PNG.
fn not_a_png() -> io::Error {
    refusal(io::ErrorKind::Unsupported, "the picture is not a PNG")
}
