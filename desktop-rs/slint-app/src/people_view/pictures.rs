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
}

/// Lets go of them while the window is hidden.
pub(crate) fn trim_caches() {
    PORTRAITS.with_borrow_mut(LruCache::clear);
}

/// The picture of the person `chat` is with, `logical` pixels wide. Empty
/// without one and until it is made. The window is drawn again then.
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
        Some(Portrait::Making) => return slint::Image::default(),
        None => {}
    }
    PORTRAITS.with_borrow_mut(|portraits| portraits.insert(key.clone(), Portrait::Making));
    crate::platform::runtime::handle().spawn_blocking(move || {
        let made = shaped(&picture.bytes, side, shape);
        let _ = slint::invoke_from_event_loop(move || {
            let changed = PeopleChange::Picture(key.org.clone(), key.user.clone());
            PORTRAITS.with_borrow_mut(|portraits| {
                portraits.insert(key, Portrait::Made(made.map(slint::Image::from_rgba8).unwrap_or_default()));
            });
            crate::with_window(|app, window| super::show(app, window, &[changed]));
        });
    });
    slint::Image::default()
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
