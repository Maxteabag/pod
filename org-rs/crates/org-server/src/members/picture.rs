//! Makes the picture that the others see from a file that a member sent. It is taken apart into
//! its pixels and put together anew, so that nothing else that was in the file is passed on, such
//! as the place it was taken.
use axum::http::StatusCode;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::{self, FilterType};
use image::metadata::Orientation;
use image::{
    DynamicImage, GenericImageView, ImageDecoder, ImageError, ImageFormat, ImageReader, Limits,
    RgbImage,
};
use org_core::ApiError;
use std::io::Cursor;
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;
use zune_jpeg::{JpegDecoder, JpegScale};

pub(super) const CONTENT_TYPE: &str = "image/jpeg";
/// The largest file, in bytes.
pub(super) const MAX_BYTES: usize = 5 * 1024 * 1024;
/// A small file can hold a picture that fills the memory. Its size is looked at first. The largest
/// that a phone takes by itself has 24 million pixels.
const MAX_PIXELS: u64 = 25_000_000;
/// It takes up to twelve bytes for each of them to unpack a file, by what kind of file it is.
const MAX_MEMORY: u64 = MAX_PIXELS * 12;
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
        "a picture has at most 5 MiB and 25 megapixels",
    )
    .with("max_bytes", MAX_BYTES)
    .with("max_pixels", MAX_PIXELS)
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
    let reader = ImageReader::new(Cursor::new(file)).with_guessed_format()?;
    let (image, orientation) = match reader.format() {
        Some(ImageFormat::Jpeg) => reduced(file)?,
        Some(ImageFormat::Png | ImageFormat::WebP) => whole(reader)?,
        _ => return Err(unsupported()),
    };
    // The middle stays the middle however it is turned, so there is less to turn if it is cut out
    // first.
    let mut middle = DynamicImage::from(middle(&image));
    drop(image);
    middle.apply_orientation(orientation);
    let small = imageops::resize(&middle.into_rgb8(), SIDE, SIDE, FilterType::CatmullRom);
    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg, QUALITY)
        .encode_image(&small)
        .map_err(|err| ApiError::internal(format!("cannot encode a picture: {err}")))?;
    Ok(jpeg)
}

fn check_size(width: u64, height: u64) -> Result<(), ApiError> {
    match width * height {
        0 => Err(unsupported()),
        pixels if pixels > MAX_PIXELS => Err(too_large()),
        _ => Ok(()),
    }
}

/// What is in a PNG or WebP file, and how it is to be turned.
fn whole(mut reader: ImageReader<Cursor<&[u8]>>) -> Result<(DynamicImage, Orientation), ApiError> {
    let mut limits = Limits::no_limits();
    limits.max_alloc = Some(MAX_MEMORY);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(refusal)?;
    let (width, height) = decoder.dimensions();
    check_size(width.into(), height.into())?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let image = DynamicImage::from_decoder(decoder).map_err(refusal)?;
    Ok((image, orientation))
}

/// The same of a JPEG, as photos are. It is made smaller while it is unpacked, as far as more than
/// enough is left of it, and so takes little memory.
fn reduced(file: &[u8]) -> Result<(DynamicImage, Orientation), ApiError> {
    let options = DecoderOptions::default()
        .set_strict_mode(false)
        .set_max_width(usize::MAX)
        .set_max_height(usize::MAX)
        .jpeg_set_out_colorspace(ColorSpace::RGB);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(file), options);
    decoder.decode_headers().map_err(|_| unsupported())?;
    let (width, height) = decoder.dimensions().ok_or_else(unsupported)?;
    check_size(width as u64, height as u64)?;
    let side = width.min(height);
    let scale = [JpegScale::Eighth, JpegScale::Quarter, JpegScale::Half]
        .into_iter()
        .find(|scale| side / scale.denominator() >= 2 * SIDE as usize);
    decoder.set_options(options.jpeg_set_scale(scale));
    let size = decoder.output_buffer_size().ok_or_else(unsupported)?;
    let mut pixels = vec![0; size];
    decoder
        .decode_into(&mut pixels)
        .map_err(|_| unsupported())?;
    let (width, height) = decoder.output_dimensions().ok_or_else(unsupported)?;
    let image = RgbImage::from_raw(width as u32, height as u32, pixels).ok_or_else(unsupported)?;
    let orientation = decoder
        .exif()
        .and_then(|exif| Orientation::from_exif_chunk(exif));
    Ok((
        image.into(),
        orientation.unwrap_or(Orientation::NoTransforms),
    ))
}

/// The square in the middle, on white where it is transparent. A large one is made smaller on the
/// way, for there may be no room for a second one of its size.
fn middle(image: &DynamicImage) -> RgbImage {
    let (width, height) = image.dimensions();
    let side = width.min(height);
    let (left, top) = ((width - side) / 2, (height - side) / 2);
    // Each pixel is the mean of a square of so many by so many, which leaves enough to work with.
    let step = (side / (2 * SIDE)).max(1);
    RgbImage::from_fn(side / step, side / step, |x, y| {
        let mut sum = [0; 3];
        for at in 0..step * step {
            let (dx, dy) = (at % step, at / step);
            let pixel = image.get_pixel(left + x * step + dx, top + y * step + dy);
            let [colors @ .., alpha] = pixel.0.map(u32::from);
            for (sum, color) in sum.iter_mut().zip(colors) {
                *sum += color * alpha + 255 * (255 - alpha);
            }
        }
        let all = 255 * step * step;
        sum.map(|sum| ((sum + all / 2) / all) as u8).into()
    })
}
