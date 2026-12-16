//! Follow the selected path through its inset clip, painted endpoints and
//! a pointer edit after the text has scrolled inside the field.
use super::*;
use beauty_compiler::geometry::status_ink;
use i_slint_core::items::{Clip, TextCursorAffinity};
use std::ops::Range;

const PATH: &str = FAVORITES[1];

fn viewport(node: &ItemRc, inset: f32) -> Option<Rect> {
    let mut clips = ancestors(node.clone())
        .take_while(|p| p.downcast::<Flickable>().is_none())
        .filter(|p| p.downcast::<Clip>().is_some_and(|c| c.as_pin_ref().clip()));
    let inner = bounds(&clips.next()?);
    let outer = bounds(&clips.next()?);
    let left = inner.0 - outer.0;
    let right = outer.0 + outer.2 - inner.0 - inner.2;
    check(
        inset > 0.
            && (left - inset).abs() <= 0.51
            && (right - inset).abs() <= 0.51
            && (inner.1 - outer.1).abs() <= 0.51
            && (inner.3 - outer.3).abs() <= 0.51,
        &format!("text clip {inner:?} clears both edges of {outer:?} by {inset}"),
    );
    Some(inner)
}

// Sample the four shaped letter cells of "work" or "west" in device
// pixels. Ignore the caret and require ink on two scanlines per cell.
fn painted(
    image: &image::RgbImage,
    edges: [u32; 5],
    lines: Range<u32>,
    cursor: Range<u32>,
    paper: [u8; 3],
    ink: [u8; 3],
) -> bool {
    edges.windows(2).all(|cell| {
        lines
            .clone()
            .filter(|&y| {
                (cell[0]..cell[1]).any(|x| {
                    !cursor.contains(&x)
                        && image
                            .get_pixel_checked(x, y)
                            .is_some_and(|p| status_ink(p.0, paper, ink))
                })
            })
            .nth(1)
            .is_some()
    })
}

fn edge(out: &str, label: &'static str, next: Option<Key>) -> Stage {
    let out = out.to_owned();
    (
        label,
        Box::new(move |_, w, t| {
            if t < Duration::from_millis(350) {
                return false;
            }
            let Some((node, form)) = target(w, "start-workspace") else {
                return false;
            };
            let Some(viewport) = viewport(&node, w.global::<crate::Design>().get_input_inset())
            else {
                check(false, "Workspace needs separate text and field clips");
                return true;
            };
            let field = node.downcast::<TextInput>().expect("workspace input");
            let input = field.as_pin_ref();
            let end = label != "Home";
            let (lo, hi, at) = if end {
                (PATH.len() - 4, PATH.len(), PATH.len())
            } else {
                (0, 5, 0)
            };
            let adapter = node.window_adapter().unwrap();
            let caret = |offset, affinity| {
                adapter
                    .renderer()
                    .text_input_cursor_rect_for_byte_offset(input, &node, offset, affinity)
            };
            let left = caret(lo, TextCursorAffinity::NextCharacter);
            let right = caret(hi, TextCursorAffinity::PreviousCharacter);
            let pos = bounds(&node);
            let (x, y, width, height) = (
                pos.0 + left.origin.x,
                pos.1 + left.origin.y,
                right.origin.x - left.origin.x,
                left.size.height,
            );
            check(
                input.text() == PATH
                    && input.has_focus()
                    && input.selection_anchor_and_cursor() == (at, at),
                "long path and caret offset",
            );
            let scale = w.window().scale_factor();
            let word = &PATH[lo..hi];
            check(
                width > 0.
                    && height > 0.
                    && within(&viewport, &form)
                    && within(&(x, y, width, height), &viewport)
                    && headless::has_text_contrast(
                        (x - 16., y - 8., width + 40., height + 16.),
                        scale,
                    ),
                &format!(
                    "{label} shows {word} from {x} to {} in {viewport:?}",
                    x + width
                ),
            );

            let px = |v: f32| (v * scale).round() as u32;
            let edges = std::array::from_fn(|i| {
                let mark = caret(hi - 4 + i, TextCursorAffinity::NextCharacter);
                px(pos.0 + mark.origin.x)
            });
            let cursor = if end { right } else { left };
            let tip = pos.0 + cursor.origin.x;
            let omit = px(tip).saturating_sub(1)..px(tip + cursor.size.width.max(1.)) + 1;
            let rgb = |c: slint::Color| [c.red(), c.green(), c.blue()];
            let palette = w.global::<crate::Palette>();
            let (paper, ink) = (rgb(palette.get_control()), rgb(palette.get_text()));
            let image = headless::frame_rgb();
            check(
                painted(&image, edges, px(y)..px(y + height), omit, paper, ink),
                &format!("{label} has glyph ink in all four cells {edges:?} outside the caret"),
            );
            // Check both margins inside the rounded frame, keeping one
            // logical pixel clear of the clip edge for device rounding.
            let a = viewport.0;
            let b = a + viewport.2;
            let middle = px(viewport.1 + viewport.3 * 0.25)..px(viewport.1 + viewport.3 * 0.75);
            let clear = (px(a - 6.)..px(a - 1.))
                .chain(px(b + 1.)..px(b + 6.))
                .all(|col| {
                    middle.clone().all(|row| {
                        image
                            .get_pixel_checked(col, row)
                            .is_some_and(|p| !status_ink(p.0, paper, ink))
                    })
                });
            check(clear, &format!("{label} leaves both text insets unpainted"));
            if let Some(key) = next {
                shot(
                    &out,
                    if end {
                        "folder-path-end"
                    } else {
                        "folder-path-home"
                    },
                );
                headless::press(key);
            } else {
                // The multibyte prefix makes a character index differ from
                // the UTF-8 byte offset at the visible start of "west".
                check(
                    pos.0 < viewport.0 - 1.,
                    "the input is panned before the click",
                );
                headless::click(x + 0.5, y + height / 2.);
                let offsets = input.selection_anchor_and_cursor();
                check(
                    offsets == (lo, lo),
                    &format!("click before west selects byte {lo}, got {offsets:?}"),
                );
                headless::type_text("x");
            }
            true
        }),
    )
}

fn edit(out: &str, inserted: bool) -> Stage {
    let out = out.to_owned();
    let mut expected = PATH.to_owned();
    let mut at = PATH.len() - 4;
    if inserted {
        expected.insert(at, 'x');
        at += 1;
    }
    (
        if inserted {
            "edit the panned path"
        } else {
            "restore the panned path"
        },
        Box::new(move |_, w, t| {
            let start = w.global::<StartAgent>();
            if t < Duration::from_millis(350)
                || start.get_editing_workspace()
                || start.get_suggestions_loading()
            {
                return false;
            }
            let Some((node, _)) = target(w, "start-workspace") else {
                return false;
            };
            let field = node.downcast::<TextInput>().expect("workspace input");
            let input = field.as_pin_ref();
            check(
                input.has_focus()
                    && input.selection_anchor_and_cursor() == (at, at)
                    && input.text() == expected.as_str()
                    && start.get_workspace() == expected.as_str(),
                &format!(
                    "the panned edit leaves the caret at byte {at} in {}",
                    input.text()
                ),
            );
            let reads = requests("GET", "/dirs");
            let last = reads.last().and_then(|r| r["query"]["path"].as_str());
            check(
                last == Some(expected.as_str()) && posts("/agents").is_empty(),
                &format!("the Host receives exactly {expected} without a launch, got {last:?}"),
            );
            if inserted {
                shot(&out, "folder-path-edit");
                headless::press(Key::Backspace);
            } else {
                headless::press(Key::End);
            }
            true
        }),
    )
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push(edge(out, "favorite", Some(Key::Home)));
    stages.push(edge(out, "Home", Some(Key::End)));
    stages.push(edge(out, "End", None));
    stages.push(edit(out, true));
    stages.push(edit(out, false));
}

#[cfg(test)]
mod tests {
    use super::painted;
    use image::{Rgb, RgbImage};

    #[test]
    fn the_caret_and_a_single_scanline_cannot_supply_missing_letters() {
        let paper = [245, 245, 240];
        let ink = [20, 20, 25];
        let mut frame = RgbImage::from_pixel(24, 10, Rgb(paper));
        let visible =
            |image: &RgbImage| painted(image, [0, 6, 12, 18, 24], 0..10, 0..2, paper, ink);
        for y in 0..10 {
            frame.put_pixel(0, y, Rgb(ink));
        }
        assert!(!visible(&frame));
        for x in 0..24 {
            frame.put_pixel(x, 4, Rgb(ink));
        }
        assert!(!visible(&frame));
        for x in [9, 15, 21] {
            frame.put_pixel(x, 5, Rgb(ink));
        }
        assert!(
            !visible(&frame),
            "the first cell has only the caret and a rule"
        );
        frame.put_pixel(3, 5, Rgb(ink));
        assert!(visible(&frame));
    }
}
