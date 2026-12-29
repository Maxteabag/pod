use super::*;
use crate::{prefs, reading_theme as reading, settings::Settings};
use beauty_compiler::{color, readability};

const DARK: &str = include_str!("../../../tests/fixtures/omarchy/tokyo-night.toml");
const LIGHT: &str = include_str!("../../../tests/fixtures/omarchy/catppuccin-latte.toml");

fn verify(source: &str, marker: bool, light: bool) -> Verified {
    let table = toml::from_str(source).unwrap();
    let theme =
        palette::compile(&table, marker, "Test").unwrap_or_else(|| panic!("rejected {source}"));
    assert_eq!(theme.spec["light"], light);
    assert!(theme.surfaces.min_text_ratio >= 7. && theme.surfaces.min_text_lc >= 75.);
    assert!(theme.surfaces.min_content_ratio >= 4.5 && theme.surfaces.min_focus_ratio >= 3.);
    assert!(readability::failures(&theme.spec).is_empty());
    for (fg, bg, ratio, lc) in color::pair_rules() {
        let rgb = |key: &str| color::parse_rgb(theme.spec[key].as_str().unwrap()).unwrap();
        assert!(color::contrast(rgb(fg), rgb(bg)) >= ratio);
        assert!(color::apca(rgb(fg), rgb(bg)).abs() >= lc);
    }
    theme
}

#[test]
fn semantic_and_ansi_palettes_preserve_the_canvas_and_accent_hue() {
    let dark = verify(DARK, true, false);
    assert_eq!(dark.spec["window"], "#1a1b26");
    let light = verify(LIGHT, false, true);
    assert_eq!(light.spec["window"], "#eff1f5");
    for (theme, original) in [(&dark, "#7aa2f7"), (&light, "#1e66f5")] {
        let hue = |hex| color::oklch(color::parse_rgb(hex).unwrap()).2;
        assert!((hue(theme.spec["accent"].as_str().unwrap()) - hue(original)).abs() < 4.);
    }
    let ansi = verify(
        "color0='#1a1b26'\ncolor7='#a9b1d6'\ncolor4='#7aa2f7'",
        false,
        false,
    );
    assert_eq!(dark.spec["accent"], ansi.spec["accent"]);
    let minimal = "bg='#1c1b1a'\nfg='#ffeed1'";
    verify(minimal, true, true);
    verify(&format!("theme_type='dark'\n{minimal}"), true, false);
    verify(
        "background='#f8f6ed'\nforeground='#333333'\naccent='invalid'",
        false,
        true,
    );
}

#[test]
fn low_contrast_and_monochrome_input_cannot_bypass_the_proofs() {
    for (bg, fg, accent, light) in [
        ("#000000", "#ffffff", "#8d8d8d", false),
        ("#ffffff", "#000000", "#6e6e6e", true),
        ("#121212", "#bebebe", "#e68e0d", false),
        ("#2e3440", "#d8dee9", "#81a1c1", false),
        ("#2d353b", "#d3c6aa", "#7fbbb3", false),
        ("#1f1f28", "#dcd7ba", "#dcd7ba", false),
        ("#1e1e2e", "#cdd6f4", "#89b4fa", false),
        ("#faf4ed", "#575279", "#56949f", true),
        ("#fffcf0", "#100f0f", "#205ea6", true),
        ("#858585", "#858585", "#858585", true),
    ] {
        verify(
            &format!(
                "background='{bg}'\nforeground='{fg}'\naccent='{accent}'\nred='{accent}'\ngreen='{accent}'\nyellow='{accent}'"
            ),
            false,
            light,
        );
    }
}

#[test]
fn incomplete_swaps_keep_the_last_good_revision_separate_from_studio() {
    let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    let active = dir.join("theme");
    let file = active.join("colors.toml");
    assert!(Snapshot::load(&dir).is_none());
    fs::create_dir_all(&active).unwrap();
    fs::write(dir.join("theme.name"), "tokyo-night\n").unwrap();
    fs::write(&file, DARK).unwrap();
    reading::restore(Some(&serde_json::json!(reading::theme("paper")))).unwrap();
    assert!(Snapshot::load(&dir).unwrap().publish());
    assert!(!Snapshot::load(&dir).unwrap().publish());
    let mut settings = Settings::in_memory();
    prefs::set_text(&mut settings, "readingtheme", OMARCHY_ID).unwrap();
    let dark = reading::paint(OMARCHY_ID);
    assert_eq!(reading::effective(OMARCHY_ID)["detail"], "Tokyo Night");
    for partial in ["", "bad TOML", "bg='#222222'", "bg='#123456'\nfg='?'"] {
        fs::write(&file, partial).unwrap();
        assert!(Snapshot::load(&dir).is_none());
        assert_eq!(reading::paint(OMARCHY_ID), dark);
    }
    fs::rename(&active, dir.join("old")).unwrap();
    assert!(Snapshot::load(&dir).is_none());
    fs::create_dir(&active).unwrap();
    fs::write(&file, LIGHT).unwrap();
    fs::write(dir.join("theme.name"), "catppuccin-latte").unwrap();
    let light = Snapshot::load(&dir).unwrap();
    let expected = light.0.clone();
    assert!(light.publish());
    assert_ne!(reading::paint(OMARCHY_ID), dark);
    assert_eq!(reading::paint(OMARCHY_ID), expected.paint);
    assert_eq!(
        reading::minimum_opacity(OMARCHY_ID),
        expected.window_minimum
    );
    assert_eq!(reading::grammar(OMARCHY_ID), expected.grammar);
    assert_eq!(prefs::theme_of(&settings), OMARCHY_ID);
    assert_eq!(reading::effective(OMARCHY_ID)["detail"], "Catppuccin Latte");
    assert_eq!(
        reading::available()
            .filter(|t| t["id"] == OMARCHY_ID)
            .count(),
        1
    );
    assert_eq!(reading::effective(reading::CUSTOM_ID)["label"], "Paper");
    fs::remove_dir_all(dir).unwrap();
}
