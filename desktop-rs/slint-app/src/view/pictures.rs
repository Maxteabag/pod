//! Pictures of this computer, read and decoded away from the UI thread: a
//! photo from a phone takes long enough to decode to drop frames.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use crate::model_sync::LruCache;

/// More than any composer shows at once: one let go of while it is shown
/// would be decoded again at the next draw, without end.
const THUMB_CAP: usize = 512;
/// The chip draws it smaller.
const THUMB_SIDE: u32 = 160;

/// The path, when it was written, and its size.
type Key = (String, u128, u64);
pub(crate) type Pixels = slint::SharedPixelBuffer<slint::Rgba8Pixel>;

#[derive(Clone)]
enum Thumb {
    Decoding,
    /// Empty when the file is no picture.
    Done(slint::Image),
}

thread_local! {
    static THUMBS: RefCell<LruCache<Key, Thumb>> = RefCell::new(LruCache::new(THUMB_CAP));
}

/// Lets go of the composer's thumbnails when the window is hidden.
pub(crate) fn trim_caches() {
    THUMBS.with_borrow_mut(LruCache::clear);
}

fn decode(path: &Path, side: u32) -> Result<Pixels, String> {
    decode_from(image::ImageReader::open(path).map_err(|e| e.to_string())?, side)
}

/// The picture in `bytes`, at most `side` on its longest side.
pub(crate) fn decode_bytes(bytes: &[u8], side: u32) -> Result<Pixels, String> {
    decode_from(image::ImageReader::new(std::io::Cursor::new(bytes)), side)
}

fn decode_from<R: std::io::BufRead + std::io::Seek>(reader: image::ImageReader<R>, side: u32) -> Result<Pixels, String> {
    let mut reader = reader.with_guessed_format().map_err(|e| e.to_string())?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16_384);
    limits.max_image_height = Some(16_384);
    limits.max_alloc = Some(512 << 20);
    reader.limits(limits);
    let decoded = reader.decode().map_err(|e| e.to_string())?;
    let decoded = if decoded.width().max(decoded.height()) > side { decoded.thumbnail(side, side) } else { decoded };
    let rgba = decoded.into_rgba8();
    Ok(Pixels::clone_from_slice(rgba.as_raw(), rgba.width(), rgba.height()))
}

/// Reads the picture at `path`, at most `side` on its longest side, and
/// hands it to `deliver` on the UI thread; none when it cannot be shown.
pub(crate) fn load(path: PathBuf, side: u32, deliver: impl FnOnce(Option<slint::Image>) + Send + 'static) {
    crate::platform::runtime::handle().spawn_blocking(move || {
        let pixels = decode(&path, side);
        if let Err(error) = &pixels {
            eprintln!("clarp-slint: cannot show {}: {error}", path.display());
        }
        let _ = slint::invoke_from_event_loop(move || deliver(pixels.ok().map(slint::Image::from_rgba8)));
    });
}

/// The thumbnail of a file attached in `session`'s composer; empty until it
/// is decoded, and the composer is then drawn again.
pub(crate) fn thumbnail(local: &str, session: &str) -> slint::Image {
    let path = Path::new(local);
    let Ok(meta) = std::fs::metadata(path) else {
        eprintln!("clarp-slint: no thumbnail for {local}");
        return slint::Image::default();
    };
    let modified = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
    let key = (local.to_owned(), modified, meta.len());
    match THUMBS.with_borrow_mut(|thumbs| thumbs.get_cloned(&key)) {
        Some(Thumb::Done(image)) => return image,
        Some(Thumb::Decoding) => return slint::Image::default(),
        None => {}
    }
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("svg")) {
        // Drawn from its shapes, not decoded.
        let image = slint::Image::load_from_path(path).unwrap_or_default();
        THUMBS.with_borrow_mut(|thumbs| thumbs.insert(key, Thumb::Done(image.clone())));
        return image;
    }
    THUMBS.with_borrow_mut(|thumbs| thumbs.insert(key.clone(), Thumb::Decoding));
    let session = session.to_owned();
    load(path.to_owned(), THUMB_SIDE, move |image| {
        THUMBS.with_borrow_mut(|thumbs| thumbs.insert(key, Thumb::Done(image.unwrap_or_default())));
        crate::with_window(|app, window| match app.chat_named(&session) {
            Some(chat) if chat.is_teammate() => {
                app.refresh_teammates(window, &[clarp_engine::people::PeopleChange::Attached(chat)]);
            }
            _ => app.refresh(&[clarp_engine::Change::Composer(session)]),
        });
    });
    slint::Image::default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_large_photo_becomes_a_small_thumbnail_and_no_picture_is_an_error() {
        let dir = std::env::temp_dir().join(format!("clarp-thumb-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let photo = dir.join("photo.png");
        image::RgbImage::from_pixel(1200, 600, image::Rgb([200, 10, 10])).save(&photo).unwrap();
        let pixels = decode(&photo, THUMB_SIDE).unwrap();
        assert_eq!((pixels.width(), pixels.height()), (160, 80));
        assert_eq!(decode(&photo, 4096).unwrap().width(), 1200, "never enlarged");
        std::fs::write(dir.join("notes.png"), "no picture").unwrap();
        assert!(decode(&dir.join("notes.png"), THUMB_SIDE).is_err());
        assert!(decode(&dir.join("gone.png"), THUMB_SIDE).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
