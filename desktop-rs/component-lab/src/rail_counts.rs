//! Inspect the production rail after switching the same live window through
//! every theme. A new feed without an explicit alert role must stay passive.
use super::*;
use clarp_core::reading_theme::{paint, themes};

#[test]
fn totals_are_neutral_and_only_attention_feeds_use_the_alert_pair() {
    let sw = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(LabPlatform { window: sw.clone() })).unwrap();
    let window = LabWindow::new().unwrap();
    window.set_story("nav-rail".into());
    window.set_rail_artifacts(100_000);
    let feeds = ["artifacts", "attention", "intentions", "other"];
    let items = feeds.map(|feed| RailItem {
        badge_kind: feed.into(),
        badge: if feed == "other" { 5 } else { 0 },
        icon_key: "artifacts".into(),
        ..Default::default()
    });
    let mut rows = items.to_vec();
    // Same four-square glyph with no badge, for a direct occlusion check.
    rows.push(RailItem {
        icon_key: "artifacts".into(),
        ..Default::default()
    });
    window.set_rail_primary(ModelRc::new(VecModel::from(rows)));
    window.show().unwrap();
    for spec in themes() {
        let id = spec["id"].as_str().unwrap();
        apply_theme(&window, id);
        let p = paint(id);
        let palette = window.global::<Palette>();
        let tint = |[a, r, g, b]: [u8; 4]| slint::Color::from_argb_u8(a, r, g, b);
        assert_eq!(palette.get_count_surface(), tint(p.count_surface));
        assert_eq!(palette.get_count_text(), tint(p.count_text));
        assert_eq!(palette.get_alert_surface(), tint(p.accent));
        assert_eq!(palette.get_alert_text(), tint(p.accent_text));
        let image = render_image(&sw, 140, 440, 2.);
        // Only the chat header shows a per-chat count. Compare the whole
        // Artifacts button with the bare grid, including the former badge area.
        // The connection button occupies one theme-dependent header slot.
        let header = window.global::<Look>().get_header_height().round() as u32;
        let button_top = |i: usize| 16 + header + 4 + i as u32 * 44;
        let reference = button_top(feeds.len());
        for (index, feed) in feeds.iter().enumerate() {
            let row = button_top(index);
            if *feed == "artifacts" {
                for y in 0..40 * 2 {
                    for x in 46 * 2..94 * 2 {
                        assert_eq!(
                            image.get_pixel(x, row * 2 + y),
                            image.get_pixel(x, reference * 2 + y),
                            "{id}: Artifacts should match the bare grid at {x},{y}"
                        );
                    }
                }
                continue;
            }
            let (fill, ink) = match *feed {
                "attention" | "intentions" => (p.accent, p.accent_text),
                _ => (p.count_surface, p.count_text),
            };
            // 56dp rail centered at x=70, 4dp inset, 48×40 buttons, 4dp gap.
            // Sample inside the 16dp badge to avoid antialiased corners.
            let top = row + 4;
            let mut paper = 0;
            let mut digits = 0;
            for y in (top + 3) * 2..(top + 13) * 2 {
                for x in 81 * 2..91 * 2 {
                    let [r, g, b, a] = image.get_pixel(x, y).0;
                    let pixel = [a, r, g, b];
                    paper += usize::from(pixel == fill);
                    // Small curved glyphs may have no fully covered pixel.
                    // Match the matrix ink tolerance after checking exact tokens.
                    if pixel.into_iter().zip(ink).all(|(a, b)| a.abs_diff(b) <= 24) {
                        digits += 1;
                    }
                }
            }
            for dy in 12..52 {
                // Reserve a two-pixel optical gap between the translated
                // four-tile mark and every count, including one digit.
                for x in 76 * 2..78 * 2 {
                    let [r, g, b, a] = image.get_pixel(x, top * 2 + dy).0;
                    assert_eq!(
                        [a, r, g, b],
                        p.sunken,
                        "{id}/{feed}: no clear badge gutter at {x},{dy}"
                    );
                }
                for x in 62 * 2..78 * 2 {
                    assert_eq!(
                        image.get_pixel(x - 4, top * 2 + dy),
                        image.get_pixel(x, (reference + 4) * 2 + dy),
                        "{id}/{feed}: count obscures the glyph at {x},{dy}"
                    );
                }
            }
            assert!(paper > 250, "{id}/{feed}: {paper} surface pixels");
            assert!(digits >= 3, "{id}/{feed}: missing digit ink");
        }
    }

    let palette = window.global::<Palette>();
    let design = window.global::<Design>();
    let theme = "studio-dark";
    apply_theme(&window, theme);
    let original = (palette.get_count_surface(), palette.get_count_text());
    let white = slint::Color::from_rgb_u8(255, 255, 255);
    slint_theme::apply(&palette, &design, theme, || {
        palette.set_sunken(white);
        palette.set_muted(white);
    });
    let fill = palette.get_count_surface();
    assert!(fill.red() > 210 && fill.red() == fill.green() && fill.green() == fill.blue());
    assert!(palette.get_count_text().red() < 100);
    apply_theme(&window, theme);
    assert_eq!(
        (palette.get_count_surface(), palette.get_count_text()),
        original
    );
}
