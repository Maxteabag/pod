//! Teammates' pictures, cut to the shape and size of the agents'. They are
//! made again from the organization's copy, and only ever held in memory.

use std::cell::RefCell;

use beauty_compiler::grammar::Avatar;
use clarp_core::chat_key::{ChatKey, UserId};
use clarp_core::media;
use clarp_core::org_client::OrgKey;
use clarp_engine::people::PeopleChange;

use crate::model_sync::LruCache;
use crate::view::pictures::{Pixels, decode_bytes};
use crate::{App, avatar_view};

const KEPT: usize = 256;

#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    org: OrgKey,
    user: UserId,
    version: String,
    side: u32,
    /// How round it is.
    corner: u32,
}

#[derive(Clone)]
enum Portrait {
    Making,
    /// Empty when it is no picture.
    Made(slint::Image),
}

thread_local! {
    static PORTRAITS: RefCell<LruCache<Key, Portrait>> = RefCell::new(LruCache::new(KEPT));
    /// The one of each person that was made last, and how round it is. It
    /// stands there, scaled, while another size or a new picture is made.
    static LATEST: RefCell<LruCache<(OrgKey, UserId), (u32, slint::Image)>> = RefCell::new(LruCache::new(KEPT));
}

/// Lets go of them while the window is hidden.
pub(crate) fn trim_caches() {
    PORTRAITS.with_borrow_mut(LruCache::clear);
    LATEST.with_borrow_mut(LruCache::clear);
}

fn meanwhile(org: &OrgKey, user: &UserId, corner: u32) -> slint::Image {
    let latest = LATEST.with_borrow_mut(|latest| latest.get_cloned(&(org.clone(), user.clone())));
    latest.filter(|(round, _)| *round == corner).map(|(_, image)| image).unwrap_or_default()
}

/// The picture of the person `chat` is with, `logical` pixels wide. Empty
/// without one, and until the first is made. The window is drawn again then.
pub(crate) fn portrait(app: &App, chat: &ChatKey, logical: f32) -> slint::Image {
    match chat {
        ChatKey::Teammate { org, user } => of(app, org, user, logical),
        ChatKey::Agent(_) => slint::Image::default(),
    }
}

pub(crate) fn of(app: &App, org: &OrgKey, user: &UserId, logical: f32) -> slint::Image {
    let Some(picture) = app.people.borrow().picture(org, user) else { return slint::Image::default() };
    let (side, shape) = avatar_view::made_for(logical);
    let key = Key { org: org.clone(), user: user.clone(), version: picture.version, side, corner: media::avatar_corner_ratio(shape).to_bits() };
    match PORTRAITS.with_borrow_mut(|portraits| portraits.get_cloned(&key)) {
        Some(Portrait::Made(image)) => return image,
        Some(Portrait::Making) => return meanwhile(org, user, key.corner),
        None => {}
    }
    PORTRAITS.with_borrow_mut(|portraits| portraits.insert(key.clone(), Portrait::Making));
    let until_then = meanwhile(org, user, key.corner);
    crate::platform::runtime::handle().spawn_blocking(move || {
        let made = shaped(&picture.bytes, side, shape);
        let _ = slint::invoke_from_event_loop(move || {
            let changed = PeopleChange::Picture(key.org.clone(), key.user.clone());
            let image = made.map(slint::Image::from_rgba8);
            if let Some(image) = image.clone() {
                LATEST.with_borrow_mut(|latest| latest.insert((key.org.clone(), key.user.clone()), (key.corner, image)));
            }
            PORTRAITS.with_borrow_mut(|portraits| portraits.insert(key, Portrait::Made(image.unwrap_or_default())));
            crate::with_window(|app, window| super::show(app, window, &[changed]));
        });
    });
    until_then
}

fn shaped(bytes: &[u8], side: u32, shape: Avatar) -> Option<Pixels> {
    // Twice the size keeps the edge of the shape smooth.
    let pixels = decode_bytes(bytes, side.saturating_mul(2).max(64)).ok()?;
    let whole = image::RgbaImage::from_raw(pixels.width(), pixels.height(), pixels.as_bytes().to_vec())?;
    let made = media::shaped_portrait(&whole, side, shape);
    Some(Pixels::clone_from_slice(made.as_raw(), made.width(), made.height()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_cut_to_the_size_and_shape_of_the_others_and_other_bytes_are_none() {
        let whole = image::RgbaImage::from_pixel(300, 200, image::Rgba([10, 120, 200, 255]));
        let png = media::png_from_rgba(300, 200, whole.into_raw()).unwrap();
        let made = shaped(&png, 48, Avatar::Round).unwrap();
        assert_eq!((made.width(), made.height()), (48, 48));
        let pixels = made.as_slice();
        assert_eq!(pixels[0].a, 0, "the corner is cut away");
        assert_eq!(pixels[24 * 48 + 24].a, 255);
        assert!(shaped(b"not a picture", 48, Avatar::Round).is_none());
    }
}
