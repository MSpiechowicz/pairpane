//! The full-size decoding of a PNG: what the child makes of a file and what it writes, and what the parent believes of an
//! answer (in this process: the real helper, its confinement and its limits are tried by `src-tauri/tests/thumb_full_helper.rs`).

use std::io::{self, Cursor, Read};
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use image::ImageFormat::{Jpeg, Png};
use image::{DynamicImage, ImageBuffer, Luma, Rgba, RgbaImage};
use pretty_assertions::assert_eq;

use super::fixtures::{encode, garbled, png_claiming, raw_png, size_of};
use super::full::{MAX_FULL_BYTES, MAX_FULL_SIDE, decode_png_full, picture, run_child, unframe};
use crate::view::heic::HEADER;
use crate::view::heic::process::read_picture;
use crate::view::is_refusal;
use crate::view::testing::idle;

/// Where a helper would be; what must not start one never reaches it.
const NOWHERE: &str = "/nonexistent/pairpane-helper";

/// The picture of `bytes` as the child gives it, split into its size and its pixels.
fn decoded(bytes: &[u8]) -> ((u32, u32), Vec<u8>) {
    let answer = picture(bytes).expect("a picture");

    (size_of(&answer), answer[HEADER..].to_vec())
}

fn refused(bytes: &[u8], kind: io::ErrorKind) {
    let error = picture(bytes).expect_err("refused");

    assert_eq!(error.kind(), kind, "{error}");
    assert!(is_refusal(&error), "the text is ours: {error}");
}

/// The picture of `width` by `height` whose pixels differ from one another.
fn varied(width: u32, height: u32) -> RgbaImage {
    RgbaImage::from_fn(width, height, |x, y| {
        Rgba([
            (x % 251) as u8,
            (y % 241) as u8,
            ((x * 7 + y * 13) % 256) as u8,
            ((x + y) % 255) as u8,
        ])
    })
}

fn png_of(image: DynamicImage) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    image.write_to(&mut out, Png).expect("encoded");

    out.into_inner()
}

#[test]
fn a_picture_comes_out_at_its_full_size_with_its_pixels_unchanged() {
    // Bigger than any thumbnail, with a different value in nearly every pixel, alpha included.
    let image = varied(3000, 2000);

    let (size, rgba) = decoded(&png_of(DynamicImage::ImageRgba8(image.clone())));

    assert_eq!(size, (3000, 2000));
    assert!(rgba == *image.as_raw(), "the pixels are the ones that were encoded");
}

#[test]
fn a_picture_smaller_than_a_thumbnail_is_not_made_bigger() {
    let (size, rgba) = decoded(&png_of(DynamicImage::ImageRgba8(varied(3, 2))));

    assert_eq!(size, (3, 2));
    assert_eq!(rgba.len(), 3 * 2 * 4);
}

#[test]
fn a_grey_scale_picture_is_expanded_to_rgba() {
    let grey = ImageBuffer::from_fn(3, 1, |x, _| Luma([[0_u8, 100, 255][x as usize]]));

    let (size, rgba) = decoded(&png_of(DynamicImage::ImageLuma8(grey)));

    assert_eq!(size, (3, 1));
    assert_eq!(rgba, [0, 0, 0, 255, 100, 100, 100, 255, 255, 255, 255, 255]);
}

#[test]
fn a_palette_picture_is_expanded_to_rgba_with_its_transparency() {
    // Three entries, the last of them half transparent, and a row of 4 pixels at 8 bits that uses all of them and one more.
    let palette: &[u8] = &[255, 0, 0, 0, 255, 0, 0, 0, 255];
    let alpha: &[u8] = &[255, 255, 128];
    let png = raw_png(4, 1, (8, 3), &[(b"PLTE", palette), (b"tRNS", alpha)], &[&[0, 1, 2, 1]]);

    let (size, rgba) = decoded(&png);

    assert_eq!(size, (4, 1));
    assert_eq!(rgba, [255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 128, 0, 255, 0, 255]);
}

#[test]
fn a_picture_of_a_few_bits_a_pixel_is_expanded_too() {
    // 4 pixels of 2 bits each in a byte: the indices 3, 2, 1, 0.
    let palette: &[u8] = &[1, 1, 1, 2, 2, 2, 3, 3, 3, 4, 4, 4];
    let png = raw_png(4, 1, (2, 3), &[(b"PLTE", palette)], &[&[0b1110_0100]]);

    let (_, rgba) = decoded(&png);

    assert_eq!(rgba, [4, 4, 4, 255, 3, 3, 3, 255, 2, 2, 2, 255, 1, 1, 1, 255]);
}

#[test]
fn sixteen_bits_a_channel_are_brought_to_eight() {
    // 0xABAB is 171 of 255 as 16 bits, whatever way it is rounded.
    let wide = |value: u16| Rgba([value, value, 0x0101, 0xFFFF]);
    let image = ImageBuffer::from_fn(2, 1, |x, _| wide([0xABAB, 0x0000][x as usize]));

    let (size, rgba) = decoded(&png_of(DynamicImage::ImageRgba16(image)));

    assert_eq!(size, (2, 1));
    assert_eq!(rgba, [0xAB, 0xAB, 1, 255, 0, 0, 1, 255]);
}

#[test]
fn a_side_over_the_limit_is_too_big_and_nothing_is_allocated_for_it() {
    for (name, bomb) in [
        ("16385 by 1", png_claiming(MAX_FULL_SIDE + 1, 1, 8, 6)),
        ("1 by 16385", png_claiming(1, MAX_FULL_SIDE + 1, 8, 6)),
        // Sides that are allowed and pixels that are not: 16384 by 4097 is more than 64 megapixels.
        ("16384 by 4097", png_claiming(MAX_FULL_SIDE, 4097, 8, 6)),
        // Pixels that are allowed and bytes that are not: 36 megapixels of 16-bit RGBA are 288 MiB.
        ("6000 by 6000 at 16 bits", png_claiming(6000, 6000, 16, 6)),
        ("100000 by 100000", png_claiming(100_000, 100_000, 8, 6)),
    ] {
        let started = Instant::now();

        let error = picture(&bomb).expect_err(name);

        assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{name}: {error}");
        assert!(is_refusal(&error), "{name}");
        assert!(started.elapsed() < Duration::from_secs(2), "{name}: refused at once");
    }
}

#[test]
fn what_is_not_a_png_is_refused_whatever_it_is() {
    for bytes in [
        encode(Jpeg, 16, 16),
        encode(image::ImageFormat::Gif, 16, 16),
        encode(image::ImageFormat::Bmp, 16, 16),
        b"just some text".to_vec(),
        Vec::new(),
        // A HEIC file is no PNG either.
        b"\0\0\0\x18ftypheic\0\0\0\0mif1heic\0\0\0\0".to_vec(),
    ] {
        refused(&bytes, io::ErrorKind::Unsupported);
    }
}

#[test]
fn a_truncated_or_garbled_png_cannot_be_decoded() {
    let whole = encode(Png, 64, 64);

    for bytes in [&whole[..whole.len() / 2], &whole[..32], &garbled(&whole)[..]] {
        refused(bytes, io::ErrorKind::InvalidData);
    }
}

/// The answer of the child for `input`, status and all.
fn answer(input: impl Read) -> (Vec<u8>, i32) {
    let mut output = Vec::new();
    let code = run_child(input, &mut output);

    (output, code)
}

#[test]
fn the_answer_is_a_status_and_the_picture_or_a_status_alone() {
    let png = encode(Png, 200, 100);

    let (written, code) = answer(&png[..]);
    assert_eq!(code, 0);
    assert_eq!(written[0], 0);
    let picture = read_picture(&written[..], MAX_FULL_SIDE).expect("a picture");
    assert_eq!(size_of(&picture), (200, 100));
    assert_eq!(picture.len(), HEADER + 200 * 100 * 4);

    for (input, status) in [
        (b"text".to_vec(), 1),
        (encode(Jpeg, 16, 16), 1),
        (png[..30].to_vec(), 2),
        (png_claiming(MAX_FULL_SIDE + 1, 1, 8, 6), 3),
    ] {
        let (written, code) = answer(&input[..]);

        assert_eq!(code, 0, "an answer was written");
        assert_eq!(written, [status]);
    }
}

/// An answer of `width` by `height` as the helper frames it, its pixels set to 7.
fn framed(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = width.to_le_bytes().to_vec();
    bytes.extend_from_slice(&height.to_le_bytes());
    bytes.resize(HEADER + (width * height * 4) as usize, 7);

    bytes
}

#[test]
fn the_parent_takes_an_answer_that_is_as_long_as_its_sides_say() {
    let picture = unframe(framed(5, 3)).expect("a picture");

    assert_eq!((picture.width, picture.height), (5, 3));
    assert_eq!(picture.rgba, vec![7; 5 * 3 * 4]);
}

#[test]
fn the_parent_believes_nothing_the_answer_claims_beyond_what_it_holds() {
    let mut longer = framed(5, 3);
    longer.push(0);

    for (name, lie) in [
        ("one byte short", framed(5, 3)[..HEADER + 59].to_vec()),
        ("one byte over", longer),
        ("no header", vec![1, 0, 0, 0]),
        ("no pixels", framed(5, 3)[..HEADER].to_vec()),
        ("a side of 0", framed(0, 3)),
        ("a side over the limit", framed(MAX_FULL_SIDE + 1, 1)),
        ("the other side over the limit", framed(1, MAX_FULL_SIDE + 1)),
        (
            "a size that overflows",
            [u32::MAX.to_le_bytes(), u32::MAX.to_le_bytes()].concat(),
        ),
    ] {
        let error = unframe(lie).expect_err(name);

        assert_eq!(error.kind(), io::ErrorKind::InvalidData, "{name}");
        assert!(is_refusal(&error), "{name}");
    }
}

#[test]
fn the_framing_of_the_answer_carries_a_picture_at_the_cap() {
    // 16384 by 4096 pixels are 64 megapixels, which are the 256 MiB the answer may hold: the header says so and the
    // reader reserves it, takes it and finds nothing after it.
    assert_eq!(u64::from(MAX_FULL_SIDE) * 4096 * 4, MAX_FULL_BYTES);

    let mut answer = vec![0_u8];
    answer.extend_from_slice(&MAX_FULL_SIDE.to_le_bytes());
    answer.extend_from_slice(&4096_u32.to_le_bytes());
    let pixels = io::repeat(9).take(MAX_FULL_BYTES);

    let whole = read_picture(Read::chain(&answer[..], pixels), MAX_FULL_SIDE).expect("a picture at the cap");
    let picture = unframe(whole).expect("a picture at the cap");

    assert_eq!((picture.width, picture.height), (MAX_FULL_SIDE, 4096));
    assert_eq!(picture.rgba.len() as u64, MAX_FULL_BYTES);
    assert!(picture.rgba.iter().all(|&byte| byte == 9));
}

#[test]
fn what_is_not_a_png_or_is_over_the_file_cap_is_refused_before_a_helper_is_started() {
    let nowhere = Path::new(NOWHERE);

    for (name, bytes, kind) in [
        ("a jpeg", encode(Jpeg, 8, 8), io::ErrorKind::Unsupported),
        ("text", b"not a picture".to_vec(), io::ErrorKind::Unsupported),
        ("nothing", Vec::new(), io::ErrorKind::Unsupported),
        (
            "over 64 MiB",
            {
                let mut big = encode(Png, 8, 8);
                big.resize(64 * 1024 * 1024 + 1, 0);
                big
            },
            io::ErrorKind::InvalidInput,
        ),
    ] {
        let error = decode_png_full(bytes, &idle(), nowhere).expect_err(name);

        assert_eq!(error.kind(), kind, "{name}");
        assert!(is_refusal(&error), "ours, not a helper that did not start: {name}");
    }
}

#[test]
fn a_flag_raised_before_the_start_starts_nothing() {
    let error = decode_png_full(encode(Png, 8, 8), &AtomicBool::new(true), Path::new(NOWHERE)).expect_err("cancelled");

    assert_eq!(error.kind(), io::ErrorKind::Interrupted);
    assert!(is_refusal(&error), "ours, not a helper that did not start");
}

#[test]
fn a_helper_that_is_not_there_is_a_failure_without_text_of_ours() {
    let error = decode_png_full(encode(Png, 8, 8), &idle(), Path::new(NOWHERE)).expect_err("no picture");

    assert!(!is_refusal(&error));
    assert_ne!(error.kind(), io::ErrorKind::NotFound, "not mistaken for a missing file");
}
