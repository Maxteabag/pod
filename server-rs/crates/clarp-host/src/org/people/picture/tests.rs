//! What is made of a photo before it leaves this computer.

use image::{GenericImageView, Rgb, RgbImage, Rgba, RgbaImage};

use super::*;
use crate::org::testing::{TAKEN_AT, photo};

fn written(picture: &DynamicImage, format: ImageFormat) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    picture.write_to(&mut out, format).unwrap();
    out.into_inner()
}

fn read(made: &[u8]) -> DynamicImage {
    image::load_from_memory_with_format(made, ImageFormat::Jpeg).unwrap()
}

fn refused(photo: &[u8]) -> (u16, String) {
    let why = made(photo).unwrap_err();
    (why.status, why.code)
}

#[test]
fn a_photo_becomes_an_upright_square_and_tells_no_place() {
    let taken = photo(600, 400, 6);
    let made_of_it = made(&taken).unwrap();
    let square = read(&made_of_it).to_rgb8();
    assert_eq!(square.dimensions(), (400, 400), "it is not made larger");
    // What was to its left stands on top once it is held upright.
    let (top, bottom) = (square.get_pixel(200, 20), square.get_pixel(200, 380));
    assert!(top[0] > 150 && top[2] < 100, "{top:?}");
    assert!(bottom[2] > 150 && bottom[0] < 100, "{bottom:?}");
    let tells = |bytes: &[u8]| {
        let mut parts = bytes.windows(TAKEN_AT.len());
        parts.any(|part| part == TAKEN_AT.as_bytes())
    };
    assert!(tells(&taken) && !tells(&made_of_it));

    let large = read(&made(&photo(1600, 1200, 1)).unwrap());
    assert_eq!(large.dimensions(), (1024, 1024));
    // Made of the same photo it is the same picture: whoever was asked about it is not asked anew.
    assert_eq!(made(&taken).unwrap(), made_of_it);
}

#[test]
fn a_picture_is_known_by_what_it_is_and_stands_on_white() {
    let clear = RgbaImage::from_fn(60, 40, |x, _| {
        Rgba(if x < 30 {
            [0, 0, 0, 0]
        } else {
            [10, 120, 200, 255]
        })
    });
    for format in [ImageFormat::Png, ImageFormat::WebP] {
        let square = read(&made(&written(&clear.clone().into(), format)).unwrap()).to_rgb8();
        assert_eq!(square.dimensions(), (40, 40));
        let (left, right) = (square.get_pixel(5, 20), square.get_pixel(35, 20));
        assert!(
            left.0.iter().all(|part| *part > 240),
            "{format:?}: {left:?}"
        );
        assert!(right[2] > 150 && right[0] < 60, "{format:?}: {right:?}");
    }
}

#[test]
fn what_is_no_picture_or_a_vast_one_is_refused_before_it_fills_the_memory() {
    let small: DynamicImage = RgbImage::from_pixel(60, 40, Rgb([10, 120, 200])).into();
    let moving = written(&small, ImageFormat::Gif);
    let broken = &written(&small, ImageFormat::Jpeg)[..200];
    for none in [&b"notes about bob"[..], b"", &moving, broken] {
        assert_eq!(refused(none), (415, "unsupported_image".to_owned()));
    }
    // A small file can say that it holds more than any computer.
    let mut vast = written(&small, ImageFormat::Png);
    vast[16..24].copy_from_slice(&[0, 1, 0, 0, 0, 1, 0, 0]);
    let sum = checksum(&vast[12..29]);
    vast[29..33].copy_from_slice(&sum.to_be_bytes());
    assert_eq!(refused(&vast), (413, "image_too_large".to_owned()));
}

/// What a part of a PNG ends with.
fn checksum(bytes: &[u8]) -> u32 {
    let sum = bytes.iter().fold(u32::MAX, |sum, byte| {
        (0..8).fold(sum ^ u32::from(*byte), |sum, _| {
            (sum >> 1) ^ (0xedb8_8320 & 0u32.wrapping_sub(sum & 1))
        })
    });
    !sum
}
