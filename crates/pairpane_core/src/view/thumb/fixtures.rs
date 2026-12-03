//! Pictures for the tests of the thumbnails, made by the encoders of the `image` crate or by hand.

use std::io::Cursor;

use image::{DynamicImage, Frame, ImageEncoder, ImageFormat, Rgba, RgbaImage};

/// The colour of the pictures: `#3080c0`, opaque.
pub(super) const COLOR: [u8; 4] = [0x30, 0x80, 0xC0, 0xFF];

/// A picture of one colour.
pub(super) fn solid(width: u32, height: u32, color: [u8; 4]) -> RgbaImage {
    RgbaImage::from_pixel(width, height, Rgba(color))
}

/// `width` by `height` pixels of [`COLOR`] in `format` (a JPEG has no alpha, so it is made from RGB).
pub(super) fn encode(format: ImageFormat, width: u32, height: u32) -> Vec<u8> {
    let image = DynamicImage::ImageRgba8(solid(width, height, COLOR));
    let image = if format == ImageFormat::Jpeg {
        DynamicImage::ImageRgb8(image.to_rgb8())
    } else {
        image
    };

    let mut out = Cursor::new(Vec::new());
    image.write_to(&mut out, format).expect("encoded");

    out.into_inner()
}

/// A GIF of two frames, the first of `first` and the second of `second`.
pub(super) fn animated_gif(width: u32, height: u32, first: [u8; 4], second: [u8; 4]) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut encoder = image::codecs::gif::GifEncoder::new(&mut out);
        for color in [first, second] {
            encoder
                .encode_frame(Frame::new(solid(width, height, color)))
                .expect("a frame");
        }
    }

    out
}

/// A JPEG of `width` by `height` pixels of [`COLOR`] whose EXIF says it is to be shown with `orientation` (1 to 8).
pub(super) fn oriented_jpeg(width: u32, height: u32, orientation: u16) -> Vec<u8> {
    // A little endian TIFF header, an IFD of one entry (the orientation, a SHORT) and no next IFD.
    let mut exif = b"II*\0".to_vec();
    exif.extend_from_slice(&8_u32.to_le_bytes());
    exif.extend_from_slice(&1_u16.to_le_bytes());
    exif.extend_from_slice(&0x112_u16.to_le_bytes());
    exif.extend_from_slice(&3_u16.to_le_bytes());
    exif.extend_from_slice(&1_u32.to_le_bytes());
    exif.extend_from_slice(&orientation.to_le_bytes());
    exif.extend_from_slice(&[0, 0]);
    exif.extend_from_slice(&0_u32.to_le_bytes());

    let pixels = solid(width, height, COLOR);
    let rgb = DynamicImage::ImageRgba8(pixels).to_rgb8();

    let mut out = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new(&mut out);
    encoder.set_exif_metadata(exif).expect("exif");
    encoder
        .write_image(rgb.as_raw(), width, height, image::ExtendedColorType::Rgb8)
        .expect("encoded");

    out
}

/// A PNG made of `chunks` (name and data of each, in order): the signature, then each chunk with its length and its CRC.
fn assemble(chunks: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();

    for (name, data) in chunks {
        let mut chunk = name.to_vec();
        chunk.extend_from_slice(data);

        png.extend_from_slice(&u32::try_from(data.len()).expect("small").to_be_bytes());
        png.extend_from_slice(&chunk);
        png.extend_from_slice(&crc32fast::hash(&chunk).to_be_bytes());
    }

    png
}

/// The data of the `IHDR` chunk: the sides, the depth and the colour type, then the compression, the filter and the
/// interlace method, all 0.
fn header_of(width: u32, height: u32, (depth, color_type): (u8, u8)) -> Vec<u8> {
    let mut header = width.to_be_bytes().to_vec();
    header.extend_from_slice(&height.to_be_bytes());
    header.extend_from_slice(&[depth, color_type, 0, 0, 0]);

    header
}

/// A PNG that claims `width` by `height` pixels of `depth` bits and the colour type `color_type` and holds no pixels
/// (its image data is an empty zlib stream that is cut short): what a decompression bomb is made of.
pub(super) fn png_claiming(width: u32, height: u32, depth: u8, color_type: u8) -> Vec<u8> {
    let header = header_of(width, height, (depth, color_type));

    // The image data, two bytes (a zlib header), then the end.
    assemble(&[(b"IHDR", &header), (b"IDAT", &[0x78, 0x01]), (b"IEND", &[])])
}

/// A PNG written by hand, for the colour types the encoder of the `image` crate cannot write (a palette): `width` by `height`
/// pixels of `depth` bits and the colour type `color_type`, with the chunks `before` (name and data, such as `PLTE`) ahead of
/// the image data and `rows` as the scanlines (each without its filter byte, which is 0).
pub(super) fn raw_png(
    width: u32,
    height: u32,
    kind: (u8, u8),
    before: &[(&[u8; 4], &[u8])],
    rows: &[&[u8]],
) -> Vec<u8> {
    use std::io::Write;

    let header = header_of(width, height, kind);

    let mut data = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    for row in rows {
        data.write_all(&[0]).expect("a filter");
        data.write_all(row).expect("a row");
    }
    let data = data.finish().expect("compressed");

    let mut chunks: Vec<(&[u8; 4], &[u8])> = vec![(b"IHDR", &header)];
    chunks.extend_from_slice(before);
    chunks.extend_from_slice(&[(b"IDAT", &data), (b"IEND", &[])]);

    assemble(&chunks)
}

/// The picture `whole` cut after its magic number and the start of its header and continued with noise.
pub(super) fn garbled(whole: &[u8]) -> Vec<u8> {
    let mut garbled = whole[..24].to_vec();
    garbled.extend((0..4000_u32).map(|at| (at.wrapping_mul(2_654_435_761) >> 24) as u8));

    garbled
}

/// Whether every pixel of `rgba` is [`COLOR`], give or take `tolerance` per channel (a JPEG is not exact).
pub(super) fn is_color(rgba: &[u8], tolerance: u8) -> bool {
    rgba.as_chunks::<4>().0.iter().all(|pixel| {
        pixel
            .iter()
            .zip(COLOR)
            .all(|(got, want)| got.abs_diff(want) <= tolerance)
    })
}

/// The width and the height in the header of an answer.
pub(super) fn size_of(answer: &[u8]) -> (u32, u32) {
    let width = u32::from_le_bytes(answer[0..4].try_into().expect("a width"));
    let height = u32::from_le_bytes(answer[4..8].try_into().expect("a height"));

    (width, height)
}
