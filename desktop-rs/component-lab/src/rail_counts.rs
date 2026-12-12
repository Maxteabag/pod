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
    let feeds = ["artifacts", "attention", "intentions", "other"];
    let items = feeds.map(|feed| RailItem {
        badge_kind: feed.into(),
        badge: if feed == "other" { 5 } else { 0 },
        icon_key: "artifacts".into(),
        ..Default::default()
    });
    window.set_rail_primary(ModelRc::new(VecModel::from(items.to_vec())));
    window.show().unwrap();
    for spec in themes() {
        let id = spec["id"].as_str().unwrap();
        apply_theme(&window, id);
        let p = paint(id);
        let image = render_image(&sw, 140, 440, 2.);
        let header = window.global::<Look>().get_header_height().round() as u32;
        for (index, feed) in feeds.iter().enumerate() {
            let (fill, ink) = match *feed {
                "attention" | "intentions" => (p.accent, p.accent_text),
                _ => (p.count_surface, p.count_text),
            };
            // 56dp rail centered at x=70, 4dp inset, 48×40 buttons, 4dp gap.
            // Sample inside the 16dp badge to avoid antialiased corners.
            let top = 16 + header + 4 + index as u32 * 44 + 4;
            let mut paper = 0;
            let mut digits = 0;
            for y in (top + 2) * 2..(top + 14) * 2 {
                for x in 78 * 2..90 * 2 {
                    let [r, g, b, a] = image.get_pixel(x, y).0;
                    let pixel = [a, r, g, b];
                    paper += usize::from(pixel == fill);
                    digits += usize::from(pixel == ink);
                }
            }
            assert!(paper > 250, "{id}/{feed}: {paper} surface pixels");
            assert!(digits > 0, "{id}/{feed}: missing digit ink");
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
    assert_eq!((palette.get_count_surface(), palette.get_count_text()), original);
}
