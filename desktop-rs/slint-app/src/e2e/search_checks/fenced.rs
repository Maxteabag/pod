//! A search jump can move the row after the last frame was presented.
//! Require the painted code input to keep the same physical bounds across
//! a fresh paint. The search bar and outer focus ring cannot supply ink.
use i_slint_backend_testing::ElementQuery;
use slint::{ComponentHandle, Model};

use super::{CODE, app_now, check, headless, shot};

#[derive(Default)]
pub(super) struct Frame {
    last: Option<(u64, [u32; 4])>,
}

impl Frame {
    pub(super) fn capture(&mut self, out: &str, name: &str, window: &crate::AppWindow) -> bool {
        let row = ElementQuery::from_root(window)
            .match_predicate(|e| e.accessible_id().as_deref() == Some("row:o-300"))
            .find_first();
        // The hidden Text only measures the line. Inspect the painted input
        // used for selection, which also has an ID in optimized checks.
        let input = row.as_ref().and_then(|e| {
            e.query_descendants()
                .match_predicate(|block| block.accessible_id().as_deref() == Some("code-input"))
                .find_first()
        });
        let Some(input) = input else {
            self.last = None;
            return false;
        };
        let (x, y, w, h) = crate::e2e::rect(&input);
        let scale = window.window().scale_factor();
        let bounds = [x, y, w, h].map(|v| (v * scale).round() as u32);
        let frame = headless::frames_drawn();
        if self
            .last
            .replace((frame, bounds))
            .is_none_or(|(prior, old)| prior == frame || old != bounds)
        {
            headless::full_frame();
            return false;
        }
        shot(out, name);
        let frame_right = row
            .and_then(|e| {
                e.query_descendants()
                    .match_predicate(|block| block.accessible_id().as_deref() == Some("code-block"))
                    .find_first()
            })
            .map(|frame| {
                let (left, _, width, _) = crate::e2e::rect(&frame);
                ((left + width) * scale).round() as u32
            });
        inspect(out, name, window, bounds, frame_right);
        true
    }
}

fn inspect(
    out: &str,
    name: &str,
    window: &crate::AppWindow,
    [x, y, w, h]: [u32; 4],
    frame_right: Option<u32>,
) {
    let mark = window.global::<crate::Palette>().get_warning();
    let Ok(frame) = image::open(format!("{out}/{name}.png")) else {
        check(false, "the fenced-code screenshot can be read");
        return;
    };
    let frame = frame.to_rgb8();
    let width = w.min(frame.width().saturating_sub(x));
    let height = h.min(frame.height().saturating_sub(y));
    if width == 0 || height == 0 {
        check(false, "the active code is inside the frame");
        return;
    }
    // The long third source line continues past the visible column. Sample
    // the inside of the frame, away from both border and scroll indicator.
    let base = window.global::<crate::Palette>().get_sunken();
    let fill = [base.red(), base.green(), base.blue()];
    let scale = window.window().scale_factor();
    let band = |dp: f32| (dp * scale).round() as u32;
    let clear = frame_right.is_some_and(|right| {
        right <= frame.width()
            && right > x + band(10.)
            && right < x + w
            && (right - band(9.)..right - band(3.)).all(|column| {
                (y..y + height).all(|row| {
                    frame
                        .get_pixel(column, row)
                        .0
                        .into_iter()
                        .zip(fill)
                        .all(|(a, b)| a.abs_diff(b) <= 1)
                })
            })
    });
    check(
        clear,
        &format!("long code keeps a clear inner gutter before {frame_right:?}"),
    );
    let crop = image::imageops::crop_imm(&frame, x, y, width, height).to_image();
    // The underline spans the word in the mark colour. The first two
    // physical lines start with identical words, four monospace columns apart.
    let ink = [mark.red(), mark.green(), mark.blue()];
    let mut underlines = Vec::new();
    let mut previous_y = None;
    for (y, row) in crop.rows().enumerate() {
        let mut run = 0;
        for (x, pixel) in row.enumerate() {
            run = if pixel.0 == ink { run + 1 } else { 0 };
            if run == 12 {
                if previous_y != Some(y.saturating_sub(1)) {
                    underlines.push((x + 1 - run, y));
                }
                previous_y = Some(y);
                break;
            }
        }
    }
    if let [(first_x, first_y), (indented_x, second_y), (_, last_y)] = underlines.as_slice() {
        // The second line's first underline is displaced by four character
        // cells. Measure one five-letter word from the first underline.
        let word_width = (*first_x..crop.width() as usize)
            .take_while(|x| crop.get_pixel(*x as u32, *first_y as u32).0 == ink)
            .count();
        let indent = indented_x.saturating_sub(*first_x);
        check(
            (5 * indent).abs_diff(4 * word_width) <= 10,
            &format!(
                "the rendered indent is four monospace columns: indent={indent}px, five-letter word={word_width}px, marks={underlines:?}"
            ),
        );
        check(
            (last_y - first_y).abs_diff(3 * (second_y - first_y)) <= 3,
            "the blank line and unwrapped source lines keep their spacing",
        );
    } else {
        check(
            false,
            &format!("expected find underlines on three separate code lines, found {underlines:?}"),
        );
    }
    let zoom = image::imageops::resize(
        &crop,
        width * 2,
        height * 2,
        image::imageops::FilterType::Nearest,
    );
    check(
        zoom.save(format!("{out}/{name}-code.png")).is_ok(),
        "saved the enlarged code and its active highlight",
    );
    let block = app_now()
        .active_messages()
        .and_then(|rows| rows.iter().find(|r| r.id == "o-300")?.blocks.row_data(0));
    check(
        block.is_some_and(|b| b.text.as_str() == CODE),
        "the displayed code keeps its literal text and spacing",
    );
}
