//! The idle selection is a flat surface. Locate the face and Story from
//! the row, so a shared shift cannot move the reference along with them.
use super::{LARGE_COMPACT, Stage, capture, check, row_portrait, scale};
use crate::e2e::explorer_row;
use slint::{ComponentHandle, Model};

#[derive(Clone, Copy, Debug)]
struct Disc {
    x: i32,
    y: i32,
    size: i32,
}

impl Disc {
    fn centered(cx: f32, cy: f32, logical: f32, dpi: f32) -> Self {
        let size = (logical * dpi).round();
        Self {
            x: (cx * dpi - size / 2.).round() as i32,
            y: (cy * dpi - size / 2.).round() as i32,
            size: size as i32,
        }
    }

    // Count the 4 × 4 subpixel centres in integer fortieths of a device
    // pixel. Both tested stroke widths (1 and 2.3px) are exact on that grid.
    // This is independent of the production image and ring generators.
    fn coverage(self, x: i32, y: i32, stroke: i32) -> i32 {
        let r = 20 * self.size;
        let outer = r * r;
        let inner = if stroke == 0 { -1 } else { (r - stroke).pow(2) };
        let axis = |d: i32| [5_i32, 15, 25, 35].map(|offset| (40 * d + offset - r).pow(2));
        let mut count = 0;
        for u in axis(x - self.x) {
            for v in axis(y - self.y) {
                count += i32::from(inner < u + v && u + v <= outer);
            }
        }
        count
    }
}

fn masks(left: f32, cy: f32, dpi: f32) -> (Disc, Disc) {
    // Compact ruled rows leave two clear logical pixels and two of
    // side padding outside the ring. The stroke needs a device-pixel gap.
    let outset = (2. + dpi.recip()).max(3.);
    let cx = left + 4. + outset + LARGE_COMPACT / 2.;
    (
        Disc::centered(cx, cy, LARGE_COMPACT, dpi),
        Disc::centered(cx, cy, LARGE_COMPACT + 2. * outset, dpi),
    )
}

pub(super) fn fractional(out: String, theme: &'static str, dpi: f32) -> Stage {
    let name = format!("story-{theme}-large-{dpi}x");
    let mut started = false;
    let mut ready = None;
    (
        "large selected Zen Story",
        Box::new(move |app, w, elapsed| {
            if !started {
                crate::platform::desktop::set_ui_scale(dpi);
                started = true;
                return false;
            }
            let Some(row @ (left, top, width, height)) = explorer_row("Rachel") else {
                return false;
            };
            let idle = w
                .get_chats()
                .iter()
                .any(|r| r.session == "rachel" && r.selected && !r.busy && r.story_unseen);
            if (scale(w) - dpi).abs() > 0.001
                || elapsed < std::time::Duration::from_millis(450)
                || row_portrait(w, "rachel") != super::side(LARGE_COMPACT, dpi)
                || !idle
                || w.global::<crate::Look>().get_keyboard_focus()
                || (w.global::<crate::AvatarArt>().get_compact() - LARGE_COMPACT).abs() > 0.01
                || w.get_sidebar_focused()
                || !w.get_explorer_compact()
                || app.engine.borrow().reading_theme() != theme
            {
                return false;
            }
            let drawn = crate::headless::frames_drawn();
            if drawn == *ready.get_or_insert(drawn) {
                return false;
            }
            let Some((image, _)) = capture(&out, &name, w, &["Rachel"], LARGE_COMPACT) else {
                check(false, &format!("{name}: missing frame"));
                return true;
            };
            let (face, ring) = masks(left, top + height / 2., dpi);
            let x0 = (left * dpi).round() as i32;
            let x1 = ((left + width) * dpi).round() as i32;
            let y0 = (top * dpi).round() as i32;
            let y1 = ((top + height) * dpi).round() as i32;
            let pad = ring.x - x0;
            let palette = w.global::<crate::Palette>();
            let rgb = |c: slint::Color| [c.red(), c.green(), c.blue()].map(i32::from);
            let paper = rgb(palette.get_control());
            let ink = rgb(palette.get_accent());
            let blue = [30, 120, 200];
            let stroke = (80. * dpi).round() as i32;
            let mut bad = 0;
            let mut first = None;
            // Include the entire leading strip and the clear pixels above,
            // below and immediately after the ring. On the right, sample
            // only empty selection space, away from timestamps and actions.
            for y in ring.y - 1..=ring.y + ring.size {
                let mid = ring.y + ring.size / 2;
                for x in (x0..=ring.x + ring.size).chain((x1 - 16..x1 - 8).filter(|_| y == mid)) {
                    let f = face.coverage(x, y, 0);
                    let r = ring.coverage(x, y, stroke);
                    let expected: [i32; 3] = std::array::from_fn(|i| {
                        let base = paper[i] * (16 - f) + blue[i] * f;
                        (base * (16 - r) + ink[i] * 16 * r + 128) / 256
                    });
                    let actual = image.get_pixel_checked(x as u32, y as u32);
                    // Premultiplication and two source-over operations can
                    // each round the edge samples before the final RGB frame.
                    if !actual
                        .is_some_and(|p| (0..3).all(|i| (i32::from(p[i]) - expected[i]).abs() <= 5))
                    {
                        bad += 1;
                        first.get_or_insert((x, y, expected, actual.copied()));
                    }
                }
            }
            check(
                pad >= 2
                    && ring.y > y0
                    && ring.y + ring.size < y1
                    && ring.x + ring.size < x1 - 16
                    && bad == 0,
                &format!(
                    "{name}: row {row:?}, face {face:?}, ring {ring:?}, leading {pad}px, {bad} wrong pixels, first {first:?}"
                ),
            );
            true
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn large_zen_rounds_both_masks_from_the_row() {
        let (face, ring) = masks(0., 60., 0.5);
        assert_eq!((face.size, ring.size), (24, 28));
        let cy = face.y + 12;
        for gap in [face.x - 1, face.x + face.size] {
            assert_eq!(
                (face.coverage(gap, cy, 0), ring.coverage(gap, cy, 40)),
                (0, 0)
            );
        }
        let (face, ring) = masks(0., 60., 1.15);
        assert_eq!((face.size, ring.size), (55, 62));
    }
}
