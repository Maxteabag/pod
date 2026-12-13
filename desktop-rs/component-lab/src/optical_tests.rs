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
    paint(&mut image, [40, 42, 120, 58], 230);
    paint(&mut image, [188, 38, 220, 62], 120);
    paint(&mut image, [190, 40, 218, 60], 40);
    paint(&mut image, [199, 43, 209, 57], 230);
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
        ("title", [40, 42, 120, 58]),
        ("key", [188, 38, 220, 62]),
        ("key digit", [199, 43, 209, 57]),
        ("key rim", [188, 38, 220, 40]),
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
        ("low title", [40, 42, 120, 58], [40, 46, 120, 62]),
        ("off-centre digit", [199, 43, 209, 57], [203, 43, 213, 57]),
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
