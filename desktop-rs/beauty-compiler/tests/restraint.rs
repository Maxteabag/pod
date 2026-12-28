#![cfg(feature = "slint-audit")]
//! The quiet interface rules: each fixture is a pattern the app once drew.
use beauty_compiler::purity;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

fn refused(body: &str) -> bool {
    let source = format!("component Sample inherits Rectangle {{ {body} }}");
    purity::inspect(&source).is_err_and(|e| e.contains("K:"))
}

#[test]
fn emphasis_never_moves_text_or_decorates_it() {
    for wrong in [
        "Text { font-weight: root.selected ? 600 : 400; }",
        "Text { font-weight: root.failed ? 600 : touch.has-hover ? 600 : 400; }",
        "Rectangle { x: 0px; width: Grid.optical3; height: parent.height; background: root.failed ? Palette.danger : Palette.accent; }",
        "Card { VerticalLayout { Rectangle { border-width: Grid.pixel; } } }",
        "CardFrame { VerticalLayout { Card { } } }",
        "UpdateCard { Rectangle { border-width: Grid.pixel; } }",
        "OrgCard { CardFrame { } }",
        r#"Image { source: @image-url("icons/sparkle.svg"); }"#,
        "Rectangle { background: @linear-gradient(90deg, Palette.accent, transparent); }",
        r#"Text { text: root.kind == "a" ? "1" : root.kind == "b" ? "2" : root.kind == "a" ? "3" : "4"; }"#,
    ] {
        assert!(refused(wrong), "accepted {wrong}");
    }
    for fine in [
        "Text { font-weight: root.failed ? 600 : 400; }",
        "Text { font-weight: root.selected ? 600 : 600; }",
        "Rectangle { x: 0px; width: Grid.optical3; height: parent.height; background: Palette.rule; }",
        "CardFrame { Rectangle { accessible-role: button; border-width: Grid.pixel; } }",
        "UpdateCard { TextButton { } }",
        "Card { Rectangle { border-width: 0px; background: Palette.sunken; } }",
        r#"Text { text: root.kind == "a" ? "1" : root.kind == "b" ? "2" : "3"; }"#,
        r#"Text { text: root.kind == "a" ? "1" : root.other == "a" ? "2" : "3"; }"#,
    ] {
        assert!(!refused(fine), "refused {fine}");
    }
}

#[test]
fn a_feature_has_one_icon_in_every_app() {
    for wrong in [
        r#"Button { accessible-label: @tr("New chat"); Image { source: @image-url("icons/plus.svg"); } }"#,
        r#"IconTextButton { text: @tr("New chat"); icon: @image-url("../icons/plus.svg"); }"#,
        r#"HeaderAction { caption: @tr("Skills"); icon: @image-url("../icons/work.svg"); }"#,
        r#"Rectangle { accessible-label: @tr("Insert skill"); HorizontalLayout { Image { source: @image-url("../icons/work.svg"); } } }"#,
        r#"Image { source: @image-url("icons/wand.svg"); }"#,
    ] {
        assert!(refused(wrong), "accepted {wrong}");
    }
    for fine in [
        r#"Button { accessible-label: @tr("New chat"); Image { source: @image-url("icons/compose.svg"); } }"#,
        r#"HeaderAction { caption: @tr("Skills"); icon: @image-url("../icons/puzzle.svg"); }"#,
        r#"IconTextButton { text: @tr("New contact"); icon: @image-url("../icons/plus.svg"); }"#,
        r#"Rectangle { accessible-role: groupbox; accessible-label: @tr("Pulse Lab"); Image { source: @image-url("icons/warning.svg"); } }"#,
        r#"Button { accessible-label: @tr("Model"); Image { source: @image-url("icons/chevron-down.svg"); } }"#,
        r#"Text { text: @tr("New chat"); }"#,
    ] {
        assert!(!refused(fine), "refused {fine}");
    }
}

#[test]
fn one_primary_button_shows_at_a_time() {
    for wrong in [
        "Button { primary: true; } Button { primary: true; }",
        "Button { primary: true; } if root.open: Button { primary: true; }",
        "if root.a: Button { primary: true; } if root.a && root.b: Button { primary: true; }",
        "for item in root.items: Button { primary: true; }",
    ] {
        assert!(refused(wrong), "accepted {wrong}");
    }
    for fine in [
        "if root.a: Button { primary: true; } if !root.a: Button { primary: true; }",
        "Button { primary: true; } PopupWindow { Button { primary: true; } }",
        "for item[index] in root.items: Button { primary: index == 0; }",
        "Button { primary: true; } Button { }",
    ] {
        assert!(!refused(fine), "refused {fine}");
    }
}

#[test]
fn a_new_badge_or_chip_uses_the_shared_one() {
    assert!(
        purity::inspect("component StateBadge inherits Rectangle { }")
            .is_err_and(|e| e.contains("K:"))
    );
    assert!(purity::inspect("component Badge inherits Rectangle { }").is_ok());
}

fn sources(dir: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, found);
        } else if path.extension().is_some_and(|e| e == "slint") {
            found.push(path);
        }
    }
}

/// A component nobody draws stays in every build and reads as if it were on
/// screen. What the app hands to Rust leaves through `app.slint`.
#[test]
fn every_exported_component_is_drawn_somewhere() {
    let mut paths = Vec::new();
    sources(Path::new("../slint-app/ui"), &mut paths);
    sources(Path::new("../component-lab/ui"), &mut paths);
    let words: BTreeMap<_, Vec<String>> = paths
        .iter()
        .map(|path| {
            let source = fs::read_to_string(path).unwrap();
            let words = source
                .lines()
                .map(|l| l.split("//").next().unwrap_or_default())
                .flat_map(|l| l.split(|c: char| !(c.is_ascii_alphanumeric() || "-_".contains(c))))
                .filter(|w| !w.is_empty())
                .map(str::to_owned)
                .collect();
            (path.clone(), words)
        })
        .collect();
    let mut count: BTreeMap<&str, usize> = BTreeMap::new();
    for word in words.values().flatten() {
        *count.entry(word).or_default() += 1;
    }
    let unused: BTreeSet<_> = words
        .iter()
        .filter(|(path, _)| path.starts_with("../slint-app") && !path.ends_with("ui/app.slint"))
        .flat_map(|(path, words)| {
            words
                .windows(3)
                .filter(|w| w[0] == "export" && w[1] == "component")
                .map(move |w| (path, w[2].as_str()))
        })
        .filter(|(_, name)| count[name] < 2)
        .collect();
    assert!(unused.is_empty(), "nothing draws {unused:?}");
}
