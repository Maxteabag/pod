//! A mask depends on the ordered snapshot and the decoder duration.
//! Only the slab cache supplies bytes or authorizes a replay.

use std::time::Instant;

use super::{Arc, Clip, POOL, Weak, resident_clip};
use crate::playback::{NOW, Playing, card};
use slint::Image;

pub(in crate::playback) struct Key {
    source: Weak<Instant>,
    parts: Vec<Weak<Vec<u8>>>,
    duration: f64,
}

impl Key {
    fn matches(&self, source: &Weak<Instant>, parts: &[Arc<Vec<u8>>], duration: f64) -> bool {
        // Weak keeps each address unique without keeping its Vec alive.
        self.duration == duration
            && self.source.ptr_eq(source)
            && self.parts.len() == parts.len()
            && self.parts.iter().zip(parts).all(|(old, new)| old.as_ptr() == Arc::as_ptr(new))
            && source.upgrade().is_some_and(|until| *until > Instant::now())
    }
}

pub(super) struct Slot {
    key: Arc<Key>,
    image: Option<Image>,
}

pub(in crate::playback) enum Probe {
    Hit(Image),
    Decode(Weak<Key>),
}

fn lookup(slot: &mut Option<Slot>, source: Weak<Instant>, parts: &[Arc<Vec<u8>>], duration: f64) -> Probe {
    if let Some(entry) = slot
        && entry.key.matches(&source, parts, duration)
        && let Some(image) = &entry.image
    {
        return Probe::Hit(image.clone());
    }
    // Each miss gets a distinct ticket, even for the same allocations.
    let key = Arc::new(Key { source, parts: parts.iter().map(Arc::downgrade).collect(), duration });
    let ticket = Arc::downgrade(&key);
    *slot = Some(Slot { key, image: None });
    Probe::Decode(ticket)
}

fn eligible(p: &Playing) -> bool {
    p.video.is_some() && p.ticker.is_none() && p.state.loaded
        && p.state.duration.is_finite() && p.state.duration > 0.
        && crate::app().is_some_and(|app| card::reusable(&app, p))
}

pub(in crate::playback) fn probe(p: &Playing, source: Weak<Instant>, parts: &[Arc<Vec<u8>>]) -> Probe {
    if !eligible(p) {
        return Probe::Decode(Weak::new());
    }
    POOL.with_borrow_mut(|slot| {
        let Some(pool) = slot.as_mut().filter(|pool| pool.session == p.session) else {
            return Probe::Decode(Weak::new());
        };
        lookup(&mut pool.mask, source, parts, p.state.duration)
    })
}

fn complete(slot: &mut Option<Slot>, ticket: &Weak<Key>, clip: &Clip, duration: f64, image: &Image) {
    if let Some(entry) = slot
        && ticket.as_ptr() == Arc::as_ptr(&entry.key)
        && let Some(source) = &clip.source
        && entry.key.matches(source, &clip.chunks, duration)
    {
        entry.image = Some(image.clone());
    }
}

pub(in crate::playback) fn remember(ticket: Weak<Key>, image: &Image, limit: usize) {
    if ticket.strong_count() == 0 {
        return;
    }
    // A still-mounted decoder can outlive the cache entry or its deadline.
    NOW.with_borrow(|now| {
        let Some(p) = now.as_ref().filter(|p| eligible(p)) else { return };
        let Ok(Some(clip)) = resident_clip(&p.path, limit) else { return };
        POOL.with_borrow_mut(|slot| {
            if let Some(pool) = slot.as_mut().filter(|pool| pool.session == p.session) {
                complete(&mut pool.mask, &ticket, &clip, p.state.duration, image);
            }
        });
    });
}

#[cfg(feature = "e2e")]
pub(in crate::playback) fn mask_bytes() -> usize {
    POOL.with_borrow(|slot| {
        let image = slot.as_ref().and_then(|pool| pool.mask.as_ref()).and_then(|m| m.image.as_ref());
        image.map_or(0, |image| {
            let size = image.size();
            size.width as usize * size.height as usize * 4
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn only_current_ordered_allocations_and_duration_match() {
        let file = Arc::new(Instant::now() + Duration::from_secs(60));
        let source = Arc::downgrade(&file);
        let parts = [Arc::new(vec![1]), Arc::new(vec![2])];
        let mut slot = None;
        let Probe::Decode(_) = lookup(&mut slot, source.clone(), &parts, 6.) else { panic!() };
        let key = &slot.as_ref().unwrap().key;
        assert_eq!(Arc::strong_count(&parts[0]), 1);
        assert!(key.matches(&source, &parts, 6.));
        assert!(!key.matches(&source, &parts, 6.0001));
        assert!(!key.matches(&source, &parts[..1], 6.));
        assert!(!key.matches(&source, &[parts[1].clone(), parts[0].clone()], 6.));
        assert!(!key.matches(&source, &[parts[0].clone(), Arc::new(vec![2])], 6.));
        let other = Arc::new(*file);
        assert!(!key.matches(&Arc::downgrade(&other), &parts, 6.));
        drop(file);
        assert!(!key.matches(&source, &parts, 6.));
        drop(parts);
        assert_eq!(key.parts[0].strong_count(), 0);
    }

    #[test]
    fn expired_source_cannot_hit_even_with_all_bytes_still_in_hand() {
        let file = Arc::new(Instant::now());
        let source = Arc::downgrade(&file);
        let parts = [Arc::new(vec![1])];
        let key = Key { source: source.clone(), parts: vec![Arc::downgrade(&parts[0])], duration: 6. };
        assert!(!key.matches(&source, &parts, 6.));
    }

    #[test]
    fn late_decode_cannot_refill_a_trimmed_or_superseded_slot() {
        let file = Arc::new(Instant::now() + Duration::from_secs(60));
        let clip = Clip { chunks: vec![Arc::new(vec![1])], source: Some(Arc::downgrade(&file)) };
        let probe = |slot: &mut Option<Slot>| lookup(slot, Arc::downgrade(&file), &clip.chunks, 6.);
        let image = Image::default();
        let mut slot = None;
        let Probe::Decode(old) = probe(&mut slot) else { panic!() };
        slot = None;
        assert_eq!(old.strong_count(), 0);
        complete(&mut slot, &old, &clip, 6., &image);
        assert!(slot.is_none());
        let Probe::Decode(replaced) = probe(&mut slot) else { panic!() };
        let Probe::Decode(current) = probe(&mut slot) else { panic!() };
        complete(&mut slot, &old, &clip, 6., &image);
        complete(&mut slot, &replaced, &clip, 6., &image);
        complete(&mut slot, &current, &clip, 5., &image);
        assert!(slot.as_ref().unwrap().image.is_none());
        complete(&mut slot, &current, &clip, 6., &image);
        assert!(matches!(probe(&mut slot), Probe::Hit(_)));
    }
}
