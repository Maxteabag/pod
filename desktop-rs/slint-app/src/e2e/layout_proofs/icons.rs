//! A visible button can still lose part of its image to an inner clip.
//! Follow the actual image from its own item tree to the window.
use super::{AppWindow, Box2, ancestors, bounds, check, descendant, root, visit};
use i_slint_core::{
    item_rendering::clip_content_box,
    item_tree::ItemRc,
    items::{Clip, ClippedImage, Flickable, ImageItem},
};
use slint::ComponentHandle;

#[derive(Clone, Copy, Debug)]
struct Region {
    frame: Box2,
    // Top left, top right, bottom right, bottom left.
    radii: [f32; 4],
}

impl Region {
    fn from_item(item: ItemRc) -> Option<Self> {
        let frame = bounds(&item);
        if item.downcast::<Flickable>().is_some() {
            return Some(Self {
                frame,
                radii: [0.; 4],
            });
        }
        let clip = item.downcast::<Clip>()?;
        let clip = clip.as_pin_ref();
        if !clip.clip() {
            return None;
        }

        // Slint scales overlapping corners together before taking the
        // inner edge of the border. A capsule may request a very large radius.
        let r = clip.logical_border_radius();
        let x = (r.top_left + r.top_right).max(r.bottom_left + r.bottom_right);
        let y = (r.top_left + r.bottom_left).max(r.top_right + r.bottom_right);
        let factor = (frame.2 / x).min(frame.3 / y).min(1.);
        let (area, r) = clip_content_box(item.geometry().size, r * factor, clip.border_width());
        Some(Self {
            frame: Box2(
                frame.0 + area.origin.x,
                frame.1 + area.origin.y,
                area.size.width,
                area.size.height,
            ),
            radii: [r.top_left, r.top_right, r.bottom_right, r.bottom_left],
        })
    }

    fn contains(self, image: Box2, scale: f32) -> bool {
        let b = self.frame;
        let (l, t) = (image.0 - b.0, image.1 - b.1);
        let (r, d) = (b.right() - image.right(), b.bottom() - image.bottom());
        b.shows(Some(image), scale)
            && [(l, t), (r, t), (r, d), (l, d)]
                .into_iter()
                .zip(self.radii)
                .all(|((x, y), radius)| {
                    (radius - x).max(0.).hypot((radius - y).max(0.)) <= radius + 0.51 / scale
                })
    }
}

pub(super) fn check_image(button: &ItemRc, id: &str, scale: f32) {
    let mut images = Vec::new();
    visit(button, &mut |item| {
        if !item.is_visible() {
            return true;
        }
        if item.downcast::<ImageItem>().is_some() || item.downcast::<ClippedImage>().is_some() {
            images.push(item.clone());
        }
        false
    });
    let [image] = images.as_slice() else {
        return check(
            false,
            &format!("{id} has one visible icon, found {}", images.len()),
        );
    };
    let icon = bounds(image);
    let clipped = ancestors(image.clone())
        .skip(1)
        .filter_map(Region::from_item)
        .find(|region| !region.contains(icon, scale));
    check(
        bounds(button).shows(Some(icon), scale) && clipped.is_none(),
        &format!("{id} full icon {icon:?} fits its button and all clips, obstruction {clipped:?}"),
    );
}

pub(in crate::e2e) fn copy(w: &AppWindow, id: &str, target: Box2) {
    let key = format!("msg-copy:{id}");
    let pane = crate::e2e::app_now().active_id();
    let Some(button) =
        descendant(&root(w), &format!("chat:{pane}")).and_then(|chat| descendant(&chat, &key))
    else {
        return check(false, &format!("missing {key} in active pane {pane}"));
    };
    let scale = w.window().scale_factor();
    let owner = bounds(&button);
    check(
        target.shows(Some(owner), scale) && owner.shows(Some(target), scale),
        &format!("{key} is the hovered button in {pane}"),
    );
    check_image(&button, &key, scale);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_inner_clip_can_leave_the_center_visible() {
        let icon = Box2(6., 6., 12., 12.);
        let frame = Region {
            frame: Box2(0., 0., 24., 24.),
            radii: [0.; 4],
        };
        for scale in [1., 1.25, 2.] {
            assert!(frame.contains(icon, scale));
            let cut = Region {
                frame: Box2(0., 0., 15., 24.),
                ..frame
            };
            assert!(cut.contains(Box2(10., 10., 4., 4.), scale));
            assert!(!cut.contains(icon, scale));
            let rounded = Region {
                radii: [0., 0., 12., 0.],
                ..frame
            };
            assert!(rounded.contains(icon, scale));
            assert!(rounded.contains(Box2(0., 0., 12., 12.), scale));
            assert!(!rounded.contains(Box2(11., 11., 12., 12.), scale));
        }
    }
}
