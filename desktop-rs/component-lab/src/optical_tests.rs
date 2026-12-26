//! Controlled raster mutations for the same detector used by the gallery.
//! Coordinates are physical pixels on a 2× surface.
use super::{Rgba, RgbaImage, analyze_and_annotate};

fn paint(image: &mut RgbaImage, rect: [u32; 4], tone: u8) {
    let [left, top, right, bottom] = rect;
    for y in top..bottom {
        for x in left..right {
            image.put_pixel(x, y, Rgba([tone, tone, tone, 255]));
        }
    }
}

fn passes(story: &str, image: &RgbaImage) -> bool {
    analyze_and_annotate(story, "calibration", 2., image)
        .0
        .symmetric
}

fn pill() -> RgbaImage {
    let mut image = RgbaImage::new(174, 64);
    paint(&mut image, [10, 10, 164, 54], 40);
    paint(&mut image, [26, 26, 38, 38], 230);
    // A full label with an ascender and a descender. Neither a clipped
    // piece of this label nor the dot can represent the entire word.
    paint(&mut image, [52, 23, 148, 37], 230);
    paint(&mut image, [56, 21, 60, 23], 230);
    paint(&mut image, [140, 37, 144, 43], 230);
    image
}

#[test]
fn label_extents_include_descenders_without_splitting_the_word() {
    let image = pill();
    for story in ["status-pill", "kit-chip", "kit-badge"] {
        assert!(passes(story, &image), "{story}");
        let mut moved = image.clone();
        paint(&mut moved, [26, 26, 38, 38], 40);
        assert!(!passes(story, &moved), "missing mark in {story}");
        paint(&mut moved, [26, 30, 38, 42], 230);
        assert!(!passes(story, &moved), "low mark in {story}");
        let mut no_caption = image.clone();
        paint(&mut no_caption, [51, 19, 149, 45], 40);
        assert!(!passes(story, &no_caption), "missing label in {story}");
    }
}

#[test]
fn empty_or_displaced_ink_cannot_report_success() {
    let mut image = pill();
    paint(&mut image, [16, 16, 158, 48], 40);
    assert!(!passes("text-button", &image));
    paint(&mut image, [26, 26, 148, 46], 210);
    assert!(!passes("text-button", &image));
}

fn card() -> RgbaImage {
    let mut image = RgbaImage::new(260, 180);
    paint(&mut image, [10, 10, 250, 170], 40);
    paint(&mut image, [40, 38, 64, 62], 230);
    paint(&mut image, [74, 42, 154, 58], 230);
    paint(&mut image, [40, 89, 220, 91], 130);
    paint(&mut image, [40, 118, 165, 142], 230);
    image
}

#[test]
fn stacked_card_requires_each_piece_in_its_own_row() {
    let image = card();
    let report = analyze_and_annotate("kit-card", "calibration", 2., &image).0;
    assert!(report.symmetric, "{report:?}");
    for (name, rect) in [
        ("icon", [40, 38, 64, 62]),
        ("title", [74, 42, 154, 58]),
        ("rule", [40, 89, 220, 91]),
        ("body", [40, 118, 165, 142]),
    ] {
        let mut broken = image.clone();
        paint(&mut broken, rect, 40);
        assert!(!passes("kit-card", &broken), "missing {name}");
    }
}

#[test]
fn the_card_inset_is_independent_of_its_width() {
    let mut image = card();
    // Extend the same surface on both sides. The outer margins still
    // match, but the divider ends no longer meet the design inset.
    paint(&mut image, [0, 10, 10, 170], 40);
    paint(&mut image, [250, 10, 260, 170], 40);
    assert!(!passes("kit-card", &image));
}

#[test]
fn balanced_outer_bounds_cannot_hide_drift_within_the_card() {
    for (name, old, new) in [
        ("low title", [74, 42, 154, 58], [74, 46, 154, 62]),
        ("low icon", [40, 38, 64, 62], [40, 42, 64, 66]),
        ("shifted icon", [40, 38, 64, 62], [46, 38, 70, 62]),
        ("dropped rule", [40, 89, 220, 91], [40, 93, 220, 95]),
        ("shifted body", [40, 118, 165, 142], [48, 118, 173, 142]),
    ] {
        let mut image = card();
        paint(&mut image, old, 40);
        paint(&mut image, new, 230);
        assert!(!passes("kit-card", &image), "{name}");
    }
}

#[test]
fn a_raised_caption_cannot_supply_its_own_background_sample() {
    let mut image = pill();
    paint(&mut image, [16, 16, 158, 48], 40);
    // The previous single sample in the top middle fell inside this word.
    paint(&mut image, [26, 16, 148, 36], 230);
    assert!(!passes("kit-chip-solid", &image));
}

#[test]
fn the_working_row_needs_its_title_between_the_icon_and_meta() {
    let mut image = RgbaImage::new(500, 80);
    paint(&mut image, [10, 10, 490, 70], 40);
    paint(&mut image, [30, 32, 46, 48], 230);
    paint(&mut image, [422, 28, 470, 52], 230);
    for story in ["working-pill", "working-pill-shimmer"] {
        paint(&mut image, [74, 30, 200, 50], 230);
        assert!(passes(story, &image));
        paint(&mut image, [74, 30, 200, 50], 40);
        assert!(!passes(story, &image));
    }
}

#[test]
fn a_row_is_judged_by_its_marks_and_not_by_its_titles_descender() {
    // Icon, a capital, a letter with a descender, a digit and a chevron.
    let marks = [[30, 32, 46, 48], [74, 30, 90, 50], [94, 36, 106, 58], [422, 30, 434, 50], [456, 32, 470, 48]];
    for (story, outline) in [("working-pill", true), ("live-tool-step", false)] {
        let draw = |low: Option<usize>| {
            let mut image = RgbaImage::new(500, 80);
            if outline {
                paint(&mut image, [10, 10, 490, 70], 40);
            }
            for (index, [l, t, r, b]) in marks.into_iter().enumerate() {
                let drop = if low == Some(index) { 4 } else { 0 };
                paint(&mut image, [l, t + drop, r, b + drop], 230);
            }
            image
        };
        assert!(passes(story, &draw(None)), "{story}");
        for index in [0, 1, 3, 4] {
            assert!(!passes(story, &draw(Some(index))), "mark {index} low in {story}");
        }
    }
}

#[test]
fn each_dot_must_survive_in_the_transparent_typing_indicator() {
    let mut image = RgbaImage::new(256, 80);
    paint(&mut image, [20, 28, 59, 52], 230);
    for x in [128, 152, 176] {
        paint(&mut image, [x, 34, x + 12, 46], 180);
    }
    assert!(passes("typing-indicator", &image));
    for x in [128, 152, 176] {
        let mut clipped = image.clone();
        paint(&mut clipped, [x, 34, x + 12, 46], 0);
        assert!(!passes("typing-indicator", &clipped), "missing dot at {x}");
    }
}
