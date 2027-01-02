//! Teammates' pictures, cut to the shape and size of the agents'. They are
//! made again from the organization's copy, and only ever held in memory.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::time::Duration;

use beauty_compiler::grammar::Avatar;
use clarp_core::chat_key::{ChatKey, UserId};
use clarp_core::media;
use clarp_core::org_client::OrgKey;
use clarp_engine::people::PeopleChange;
use tokio::sync::Semaphore;

use crate::model_sync::LruCache;
use crate::platform::runtime;
use crate::view::pictures::{Pixels, decode_bytes};
use crate::{App, avatar_view};

/// So many stay, and all that is on the screen.
const KEPT: usize = 256;
/// What is made within this time is shown together.
const TOGETHER: Duration = Duration::from_millis(30);
/// However many people a list has, only a few are made at a time.
static MAKERS: Semaphore = Semaphore::const_new(4);

#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    org: OrgKey,
    user: UserId,
    version: String,
    side: u32,
    /// How round it is.
    corner: u32,
}

/// What is drawn over and over, and takes its time to make. All that the last
/// drawing needed stays, however much that is: a list that is longer than
/// what is kept would have them made again for ever.
struct Portraits<K, V> {
    /// With the drawing that needed it last.
    made: HashMap<K, (V, u64)>,
    making: HashSet<K>,
    drawing: u64,
}

impl<K, V> Default for Portraits<K, V> {
    fn default() -> Self {
        Self { made: HashMap::new(), making: HashSet::new(), drawing: 0 }
    }
}

impl<K: Clone + Eq + Hash, V: Clone> Portraits<K, V> {
    fn look(&mut self, key: &K) -> Option<V> {
        let (value, needed) = self.made.get_mut(key)?;
        *needed = self.drawing;
        Some(value.clone())
    }

    /// Whether somebody has to make it. It is asked for with each drawing
    /// until it is there.
    fn begin(&mut self, key: &K) -> bool {
        self.making.insert(key.clone())
    }

    fn take(&mut self, key: K, value: V) {
        self.making.remove(&key);
        self.made.insert(key, (value, self.drawing));
    }

    /// Everything was drawn. Of what it did not need the oldest go.
    fn drawn(&mut self) {
        let too_many = self.made.len().saturating_sub(KEPT);
        if too_many > 0 {
            let unused = self.made.iter().filter(|(_, (_, needed))| *needed < self.drawing);
            let mut unused: Vec<_> = unused.map(|(key, (_, needed))| (*needed, key.clone())).collect();
            unused.sort_by_key(|(needed, _)| *needed);
            for (_, key) in unused.into_iter().take(too_many) {
                self.made.remove(&key);
            }
        }
        self.drawing += 1;
    }
}

thread_local! {
    /// An empty one stands for what is no picture.
    static PORTRAITS: RefCell<Portraits<Key, slint::Image>> = RefCell::default();
    /// Whose was made and is not shown yet.
    static READY: RefCell<Vec<PeopleChange>> = const { RefCell::new(Vec::new()) };
    /// The one of each person that was made last, and how round it is. It
    /// stands there, scaled, while another size or a new picture is made.
    static LATEST: RefCell<LruCache<(OrgKey, UserId), (u32, slint::Image)>> = RefCell::new(LruCache::new(KEPT));
}

/// Lets go of them while the window is hidden.
pub(crate) fn trim_caches() {
    PORTRAITS.with_borrow_mut(|portraits| portraits.made.clear());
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
    if let Some(image) = PORTRAITS.with_borrow_mut(|portraits| portraits.look(&key)) {
        return image;
    }
    let until_then = meanwhile(org, user, key.corner);
    if PORTRAITS.with_borrow_mut(|portraits| portraits.begin(&key)) {
        runtime::handle().spawn(async move {
            let _maker = MAKERS.acquire().await;
            let made = tokio::task::spawn_blocking(move || shaped(&picture.bytes, side, shape)).await;
            let _ = slint::invoke_from_event_loop(move || take(key, made.ok().flatten()));
        });
    }
    until_then
}

/// One was made. Each could draw every list again, and there can be hundreds.
fn take(key: Key, made: Option<Pixels>) {
    let image = made.map(slint::Image::from_rgba8);
    if let Some(image) = image.clone() {
        LATEST.with_borrow_mut(|latest| latest.insert((key.org.clone(), key.user.clone()), (key.corner, image)));
    }
    let changed = PeopleChange::Picture(key.org.clone(), key.user.clone());
    PORTRAITS.with_borrow_mut(|portraits| portraits.take(key, image.unwrap_or_default()));
    let first = READY.with_borrow_mut(|ready| {
        ready.push(changed);
        ready.len() == 1
    });
    if first {
        slint::Timer::single_shot(TOGETHER, || {
            let ready = READY.take();
            crate::with_window(|app, window| super::show(app, window, &ready));
            PORTRAITS.with_borrow_mut(Portraits::drawn);
        });
    }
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

    /// A list can have more people than are kept. It is drawn again each time
    /// that some are ready.
    #[test]
    fn a_long_list_has_each_picture_made_once() {
        let mut portraits = Portraits::<usize, usize>::default();
        let (mut waiting, mut made) = (Vec::new(), 0);
        loop {
            for person in 0..3 * KEPT {
                if portraits.look(&person).is_none() && portraits.begin(&person) {
                    waiting.push(person);
                }
            }
            portraits.drawn();
            if waiting.is_empty() {
                break;
            }
            for person in waiting.drain(..waiting.len().min(8)) {
                portraits.take(person, person);
                made += 1;
            }
            assert!(made <= 3 * KEPT, "some are made again");
        }
        assert_eq!((made, portraits.made.len()), (3 * KEPT, 3 * KEPT));

        // Another page has fewer of them.
        assert!((0..20).all(|person| portraits.look(&person).is_some()));
        portraits.drawn();
        assert_eq!(portraits.made.len(), KEPT);
        assert!((0..20).all(|person| portraits.look(&person).is_some()), "what is on the screen stays");
    }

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
