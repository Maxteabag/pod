//! Makes the picture that the others see from a file that a member sent. It is taken apart into
//! its pixels and put together anew, so that nothing else that was in the file is passed on, such
//! as the place it was taken.
use axum::http::StatusCode;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::{self, FilterType};
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageError, ImageFormat, ImageReader, Limits, RgbImage};
use org_core::ApiError;
use std::io::Cursor;

pub(super) const CONTENT_TYPE: &str = "image/jpeg";
/// The largest file, in bytes.
pub(super) const MAX_BYTES: usize = 5 * 1024 * 1024;
/// A small file can hold a picture that fills the memory. Its size is looked at first.
const MAX_PIXELS: u64 = 40_000_000;
/// At most four channels of two bytes each, and as much again to work in.
const MAX_MEMORY: u64 = MAX_PIXELS * 16;
const SIDE: u32 = 512;
const QUALITY: u8 = 85;

fn unsupported() -> ApiError {
    ApiError::new(
        StatusCode::UNSUPPORTED_MEDIA_TYPE,
        "unsupported_image",
        "a picture is a JPEG, PNG or WebP file",
    )
}

pub(super) fn too_large() -> ApiError {
    ApiError::new(
        StatusCode::PAYLOAD_TOO_LARGE,
        "image_too_large",
        "a picture has at most 5 MiB and 40 megapixels",
    )
}

fn refusal(err: ImageError) -> ApiError {
    match err {
        ImageError::Limits(_) => too_large(),
        _ => unsupported(),
    }
}

/// The square in the middle, upright, on white where it is transparent, as a JPEG.
pub(super) fn portrait(file: &[u8]) -> Result<Vec<u8>, ApiError> {
    // By what it is, and not by what it is said to be.
    let mut reader = ImageReader::new(Cursor::new(file)).with_guessed_format()?;
    let Some(ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::WebP) = reader.format() else {
        return Err(unsupported());
    };
    let mut limits = Limits::no_limits();
    limits.max_alloc = Some(MAX_MEMORY);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(refusal)?;
    let (width, height) = decoder.dimensions();
    if u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(too_large());
    }
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut image = DynamicImage::from_decoder(decoder).map_err(refusal)?;
    let side = width.min(height);
    if side == 0 {
        return Err(unsupported());
    }
    // The middle stays the middle however it is turned, so there is less to turn if it is cut out
    // first.
    image = image.crop_imm((width - side) / 2, (height - side) / 2, side, side);
    image.apply_orientation(orientation);
    let small = imageops::resize(&on_white(image), SIDE, SIDE, FilterType::CatmullRom);
    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg, QUALITY)
        .encode_image(&small)
        .map_err(|err| ApiError::internal(format!("cannot encode a picture: {err}")))?;
    Ok(jpeg)
}

fn on_white(image: DynamicImage) -> RgbImage {
    if !image.color().has_alpha() {
        return image.into_rgb8();
    }
    let image = image.into_rgba8();
    RgbImage::from_fn(image.width(), image.height(), |x, y| {
        let [r, g, b, alpha] = image.get_pixel(x, y).0;
        let over = |channel: u8| {
            let (channel, alpha) = (u16::from(channel), u16::from(alpha));
            ((channel * alpha + 255 * (255 - alpha) + 127) / 255) as u8
        };
        [over(r), over(g), over(b)].into()
    })
}
