//! A displayed list already owns an image per row. Keep a handle to that
//! same image until the list replaces it. A sweep over more rows than the
//! decoder's history can hold must not evict its own results.

use std::collections::HashMap;

use slint::Image;

#[derive(Clone, Copy)]
pub(crate) enum List {
    Chats,
    Rooms,
    Archive,
}

#[derive(Clone)]
struct Picture {
    key: String,
    image: Image,
}

/// One result per distinct source in the current list, including settled
/// failures. A different size can borrow the old picture while it loads.
#[derive(Default)]
pub(crate) struct Rows(HashMap<String, Picture>);

pub(super) fn source(key: &str) -> &str {
    // Job keys end in @<device side>.png. The prefix includes the shape and
    // the Host-qualified source hash or ordered pair of source hashes.
    key.rsplit_once('@').map_or(key, |(name, _)| name)
}

// Rows can keep the portrait they already show while the decoder makes
// the new silhouette. Only the final shape suffix varies. Preserve the
// entire Host-qualified path and the order of a pair.
fn identity(key: &str) -> &str {
    let name = source(key);
    name.strip_suffix(".soft").or_else(|| name.strip_suffix(".tile")).unwrap_or(name)
}

impl Rows {
    pub(super) fn show(&mut self, key: &str, image: &Image) {
        self.0.insert(identity(key).to_owned(), Picture { key: key.to_owned(), image: image.clone() });
    }
}

#[derive(Default)]
pub(super) struct Displayed {
    lists: [Rows; 3],
    // A large batch can outrun the 100 ms refresh. Keep requested
    // results available through the next pass even if the LRU fills.
    arrivals: HashMap<String, Image>,
}

impl Displayed {
    pub(super) fn replace(&mut self, list: List, rows: Rows) {
        self.lists[list as usize] = rows;
    }

    pub(super) fn arrived(&mut self, key: &str, image: &Image) {
        self.arrivals.insert(key.to_owned(), image.clone());
    }

    pub(super) fn refreshed(&mut self) {
        self.arrivals.clear();
    }

    pub(super) fn exact(&self, key: &str) -> Option<&Image> {
        self.arrivals.get(key).or_else(|| {
            let name = identity(key);
            self.lists.iter().filter_map(|rows| rows.0.get(name))
                .find(|old| old.key == key).map(|old| &old.image)
        })
    }

    pub(super) fn fallback(&self, key: &str, rows: Option<&mut Rows>) -> Option<Image> {
        let name = identity(key);
        let old = self.lists.iter().filter_map(|list| list.0.get(name)).find(|p| {
            p.image.size().width > 0 && (rows.is_some() || source(&p.key) == source(key))
        })?;
        // Keep the actual key so the new size and shape still get decoded.
        if let Some(rows) = rows {
            rows.0.insert(name.to_owned(), old.clone());
        }
        Some(old.image.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(side: u32) -> Image {
        Image::from_rgba8(slint::SharedPixelBuffer::new(side, side))
    }

    #[test]
    fn delivered_results_survive_a_whole_fleet_then_leave_with_its_rows() {
        let mut held = Displayed::default();
        let pixels = image(3);
        for i in 0..1500 {
            held.arrived(&format!("source-{i}@3.png"), &pixels);
        }
        let mut rows = Rows::default();
        for i in 0..1500 {
            let key = format!("source-{i}@3.png");
            rows.show(&key, held.exact(&key).unwrap());
        }
        held.replace(List::Chats, rows);
        held.refreshed();
        assert_eq!(held.lists[List::Chats as usize].0.len(), 1500);
        assert!(held.arrivals.is_empty());
        for i in (0..1500).rev() {
            assert_eq!(held.exact(&format!("source-{i}@3.png")), Some(&pixels));
        }
        held.replace(List::Chats, Rows::default());
        assert!(held.exact("source-0@3.png").is_none());
    }

    #[test]
    fn theme_change_keeps_the_displayed_face_until_the_new_shape_arrives() {
        let mut held = Displayed::default();
        let mut rows = Rows::default();
        let round = "user@host/a+b@52.png";
        let tile = "user@host/a+b.tile@52.png";
        rows.show(round, &image(52));
        held.replace(List::Chats, rows);
        let mut next = Rows::default();
        assert!(held.fallback(tile, None).is_none());
        for other in ["user@peer/a+b.tile@52.png", "user@host/b+a.soft@52.png"] {
            assert!(held.fallback(other, Some(&mut next)).is_none());
        }
        assert_eq!(held.fallback(tile, Some(&mut next)), held.exact(round).cloned());
        held.replace(List::Chats, next);
        assert!(held.exact(round).is_some());
        assert!(held.exact(tile).is_none());
        let replacement = image(52);
        held.arrived(tile, &replacement);
        assert_eq!(held.exact(tile), Some(&replacement));
    }

    #[test]
    fn resizing_preserves_only_same_source_fallbacks_and_keeps_list_owners_separate() {
        let mut held = Displayed::default();
        let mut rooms = Rows::default();
        rooms.show("host-a+host-b@24.png", &image(24));
        held.replace(List::Rooms, rooms);
        let mut archive = Rows::default();
        archive.show("bad@24.png", &Image::default());
        held.replace(List::Archive, archive);
        let mut resized = Rows::default();
        assert!(held.fallback("host-b+host-a@36.png", Some(&mut resized)).is_none());
        assert!(held.fallback("host-a+other@36.png", Some(&mut resized)).is_none());
        assert!(held.fallback("bad@36.png", Some(&mut resized)).is_none());
        assert_eq!(held.fallback("host-a+host-b@36.png", Some(&mut resized)).unwrap().size().width, 24);
        assert_eq!(held.fallback("host-a+host-b@36.png", None).unwrap().size().width, 24);
        held.replace(List::Rooms, resized);
        assert!(held.exact("host-a+host-b@36.png").is_none());
        assert!(held.exact("host-a+host-b@24.png").is_some());
        held.arrived("host-a+host-b@36.png", &image(36));
        let mut next = Rows::default();
        next.show("host-a+host-b@36.png", held.exact("host-a+host-b@36.png").unwrap());
        held.replace(List::Rooms, next);
        held.refreshed();
        assert!(held.exact("host-a+host-b@24.png").is_none());
        assert_eq!(held.exact("host-a+host-b@36.png").unwrap().size().width, 36);
        assert!(held.exact("bad@24.png").is_some());
        held.replace(List::Archive, Rows::default());
        assert!(held.exact("bad@24.png").is_none());
    }
}
