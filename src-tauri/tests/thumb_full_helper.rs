//! The real executable as the full-size PNG decoder of the clipboard: the thumbnail helper started with `full` where it is
//! given a side, through `decode_png_full`. A picture comes out whole, a picture over a cap is refused without the helper
//! allocating for it, what is no PNG starts no helper, and a raised flag stops the one that runs. The thumbnails and the
//! confinement of the helper are tried by `thumb_helper.rs`.

use std::io::Cursor;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{DynamicImage, GrayImage, ImageEncoder, ImageFormat, Luma, Rgba, RgbaImage};
use pairpane_core::view::is_refusal;
use pairpane_core::view::thumb::{CHILD_ARG, FULL_ARG, MAX_FULL_BYTES, MAX_FULL_SIDE, decode_png_full, helper_command};

mod common;

use common::finish;

/// The app's own executable, which is the helper.
fn program() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_pairpane"))
}

/// `image` as a PNG, written fast and with the `Sub` filter: the pictures here are big and mostly of one value, which that
/// filter turns into zeros that compress to almost nothing (a PNG of 64 megapixels must stay under the 64 MiB the helper
/// takes, and without a filter a picture of one value that is not 0 does not).
fn png(image: &DynamicImage) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    PngEncoder::new_with_quality(&mut out, CompressionType::Fast, FilterType::Sub)
        .write_image(image.as_bytes(), image.width(), image.height(), image.color().into())
        .expect("encoded");

    out.into_inner()
}

/// A picture of `width` by `height` pixels whose values differ from one another, alpha included (a hash of the place).
fn varied(width: u32, height: u32) -> RgbaImage {
    RgbaImage::from_fn(width, height, |x, y| {
        let hash = (x.wrapping_mul(0x9E37_79B1) ^ y.wrapping_mul(0x85EB_CA6B)).wrapping_mul(0xC2B2_AE35);

        Rgba(hash.to_le_bytes())
    })
}

#[test]
fn a_picture_comes_back_whole_from_the_helper_with_its_pixels() {
    let image = varied(3000, 2000);

    let picture = decode_png_full(
        png(&DynamicImage::ImageRgba8(image.clone())),
        &AtomicBool::new(false),
        program(),
    )
    .expect("a picture");

    assert_eq!((picture.width, picture.height), (3000, 2000));
    assert!(
        picture.rgba == *image.as_raw(),
        "the pixels are the ones that were encoded"
    );
}

#[test]
fn a_grey_scale_picture_is_expanded_to_rgba_by_the_helper() {
    let grey = GrayImage::from_fn(4, 2, |x, _| Luma([(x * 80) as u8]));

    let picture =
        decode_png_full(png(&DynamicImage::ImageLuma8(grey)), &AtomicBool::new(false), program()).expect("a picture");

    assert_eq!((picture.width, picture.height), (4, 2));
    let row = [0, 0, 0, 255, 80, 80, 80, 255, 160, 160, 160, 255, 240, 240, 240, 255];
    assert_eq!(picture.rgba, [row, row].concat());
}

/// A picture at the cap, 64 megapixels (256 MiB of RGBA), is decoded and sent under the helper's limits (its address
/// space on Linux, its job on Windows): the decoded picture, the RGBA made of it and the answer are all in its memory.
#[test]
fn a_picture_at_the_cap_goes_through_the_helper_under_its_limits() {
    let side = 8192;
    let grey = GrayImage::from_pixel(side, side, Luma([77]));
    assert_eq!(u64::from(side) * u64::from(side) * 4, MAX_FULL_BYTES);

    let picture =
        decode_png_full(png(&DynamicImage::ImageLuma8(grey)), &AtomicBool::new(false), program()).expect("a picture");

    assert_eq!((picture.width, picture.height), (side, side));
    assert_eq!(picture.rgba.len() as u64, MAX_FULL_BYTES);
    assert!(
        picture
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .all(|pixel| pixel == &[77, 77, 77, 255])
    );
}

#[test]
fn a_picture_over_a_cap_is_too_big_at_once() {
    let started = Instant::now();

    for (name, image) in [
        ("16385 by 1", GrayImage::new(MAX_FULL_SIDE + 1, 1)),
        ("1 by 16385", GrayImage::new(1, MAX_FULL_SIDE + 1)),
        // Sides that are allowed and pixels that are not: more than 64 megapixels.
        ("16384 by 4097", GrayImage::new(MAX_FULL_SIDE, 4097)),
    ] {
        let error = decode_png_full(
            png(&DynamicImage::ImageLuma8(image)),
            &AtomicBool::new(false),
            program(),
        )
        .expect_err(name);

        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput, "{name}: {error}");
        assert!(is_refusal(&error), "{name}");
        assert_eq!(error.to_string(), "the image is too big to show here", "{name}");
    }

    // Nothing was allocated for them: a decode of one would have taken seconds, or ended by the helper's limit on memory.
    assert!(started.elapsed() < Duration::from_secs(15));
}

#[test]
fn what_is_not_a_png_is_refused_and_a_damaged_png_cannot_be_decoded() {
    let whole = png(&DynamicImage::ImageRgba8(varied(64, 64)));
    let mut jpeg = Cursor::new(Vec::new());
    DynamicImage::ImageRgb8(image::RgbImage::new(8, 8))
        .write_to(&mut jpeg, ImageFormat::Jpeg)
        .expect("encoded");

    for (name, bytes, kind) in [
        ("a jpeg", jpeg.into_inner(), std::io::ErrorKind::Unsupported),
        (
            "text",
            b"hello, not a picture".to_vec(),
            std::io::ErrorKind::Unsupported,
        ),
        (
            "a cut png",
            whole[..whole.len() / 2].to_vec(),
            std::io::ErrorKind::InvalidData,
        ),
        (
            "a png that ends in noise",
            [&whole[..24], &[0xA5; 4000][..]].concat(),
            std::io::ErrorKind::InvalidData,
        ),
    ] {
        let error = decode_png_full(bytes, &AtomicBool::new(false), program()).expect_err(name);

        assert_eq!(error.kind(), kind, "{name}: {error}");
        assert!(is_refusal(&error), "{name}");
    }
}

#[test]
fn a_flag_raised_while_the_helper_decodes_stops_it() {
    // 8192 by 8192 pixels of one value: a few kilobytes to send and a quarter of a gigabyte to make, which takes the
    // helper longer than the flag takes to come.
    let bytes = png(&DynamicImage::ImageLuma8(GrayImage::new(8192, 8192)));
    let cancel = AtomicBool::new(false);

    let error = std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(20));
            cancel.store(true, Ordering::Relaxed);
        });

        decode_png_full(bytes, &cancel, program()).expect_err("stopped")
    });

    assert_eq!(error.kind(), std::io::ErrorKind::Interrupted);
    assert!(is_refusal(&error));
}

#[test]
fn the_helper_told_to_decode_in_full_answers_with_a_status_and_the_whole_picture() {
    let child = pairpane_core::process::spawn(&mut helper_command(program(), &[CHILD_ARG, FULL_ARG]))
        .expect("the helper starts");

    let (answer, exited_well) = finish(child, &png(&DynamicImage::ImageRgba8(varied(300, 150))));

    assert!(exited_well);
    assert_eq!(answer[0], 0);
    assert_eq!(&answer[1..5], 300_u32.to_le_bytes());
    assert_eq!(&answer[5..9], 150_u32.to_le_bytes());
    assert_eq!(answer.len(), 1 + 8 + 300 * 150 * 4);

    // 1: no PNG, which the helper tells even though the parent would not have started it.
    let child = pairpane_core::process::spawn(&mut helper_command(program(), &[CHILD_ARG, FULL_ARG]))
        .expect("the helper starts");
    let (answer, exited_well) = finish(child, b"hello");
    assert!(exited_well);
    assert_eq!(answer, [1]);
}
