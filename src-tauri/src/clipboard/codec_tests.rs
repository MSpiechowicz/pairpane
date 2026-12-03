//! Tests of the PNG that a picture of the clipboard is sent as. The decoder here is the `png` crate's, in the tests only:
//! the app decodes a picture that came from a device in its helper process.

use pairpane_core::view::thumb::{MAX_FULL_SIDE, Picture};

use super::codec::{Unencoded, encode_png};

fn decode(bytes: &[u8]) -> (u32, u32, Vec<u8>) {
    let mut reader = png::Decoder::new(std::io::Cursor::new(bytes))
        .read_info()
        .expect("a PNG");
    let mut pixels = vec![0; reader.output_buffer_size().expect("a size")];
    let info = reader.next_frame(&mut pixels).expect("a frame");
    pixels.truncate(info.buffer_size());

    assert_eq!(
        (info.color_type, info.bit_depth),
        (png::ColorType::Rgba, png::BitDepth::Eight)
    );

    (info.width, info.height, pixels)
}

fn varied(width: u32, height: u32) -> Picture {
    let rgba = (0..width * height * 4)
        .map(|at| u8::try_from(at.wrapping_mul(2_654_435_761) >> 24).expect("a byte"))
        .collect();

    Picture { width, height, rgba }
}

#[test]
fn a_picture_comes_back_from_its_png_pixel_for_pixel() {
    let picture = varied(37, 23);

    let png = encode_png(&picture).expect("encoded");
    let (width, height, rgba) = decode(&png);

    assert_eq!((width, height), (37, 23));
    assert!(rgba == picture.rgba, "the pixels are the ones that were encoded");
}

#[test]
fn transparency_is_kept() {
    let picture = Picture {
        width: 2,
        height: 1,
        rgba: vec![10, 20, 30, 0, 40, 50, 60, 255],
    };

    let (_, _, rgba) = decode(&encode_png(&picture).expect("encoded"));

    assert_eq!(rgba, picture.rgba);
}

#[test]
fn a_picture_without_pixels_is_not_encoded() {
    let empty = Picture {
        width: 0,
        height: 4,
        rgba: Vec::new(),
    };

    assert_eq!(encode_png(&empty), Err(Unencoded::Invalid));
}

#[test]
fn pixels_that_are_not_as_many_as_the_sides_say_are_not_encoded() {
    let short = Picture {
        width: 2,
        height: 2,
        rgba: vec![0; 15],
    };

    assert_eq!(encode_png(&short), Err(Unencoded::Invalid));
}

#[test]
fn a_picture_over_the_side_the_receiver_decodes_is_too_large_and_is_refused_before_any_pixel_is_read() {
    let wide = Picture {
        width: MAX_FULL_SIDE + 1,
        height: 1,
        rgba: Vec::new(),
    };

    assert_eq!(encode_png(&wide), Err(Unencoded::TooLarge));
}

#[test]
fn a_picture_over_the_pixels_the_receiver_decodes_is_too_large() {
    // 8192 by 8193 pixels are a little over 256 MiB of RGBA; the claim alone is enough to refuse it.
    let big = Picture {
        width: 8192,
        height: 8193,
        rgba: Vec::new(),
    };

    assert_eq!(encode_png(&big), Err(Unencoded::TooLarge));
}
