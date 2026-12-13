//! At the 1280 × 800 desktop fixture, the 320 px sidebar leaves a
//! measured 836 px line beside a Keyboard toggle. Plex Mono advances by
//! 600 units per 1000 in the embedded Latin typeface. Check whole labels
//! here because accessibility strings remain intact even after elision.
use std::{fs, path::Path};

#[test]
fn keyboard_mode_descriptions_fit_the_rendered_row() {
    let mut crowded = vec![];
    for locale in ["nb", "es", "fr"] {
        let catalog = Path::new("../i18n")
            .join(locale)
            .join("LC_MESSAGES/clarp-slint.po");
        let strings = fs::read_to_string(&catalog).unwrap();
        let mut checked = 0;
        for block in strings.split("\n\n").filter(|s| {
            s.lines().any(|l| {
                l == r#"msgid "Show keyboard hints""#
                    || l.starts_with(r#"msgid "Show the shortcut bar and, in keyboard mode,"#)
            })
        }) {
            let line = block
                .lines()
                .find_map(|s| s.strip_prefix("msgstr "))
                .unwrap();
            let text: String = serde_json::from_str(line).unwrap();
            assert!(!text.is_empty(), "missing {locale} translation");
            let pixels = text.chars().count() as f32 * 12. * 0.60;
            if pixels > 836. {
                crowded.push(format!("{locale} needs {pixels:.1}px on the 836px line"));
            }
            checked += 1;
        }
        assert_eq!(checked, 2, "expected a label and a description");
    }
    assert!(crowded.is_empty(), "{}", crowded.join(", "));
}
