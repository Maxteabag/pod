#![cfg(feature = "slint-audit")]
use beauty_compiler::{
    geometry::{Box2, RAIL_BADGES, rail_aligned},
    purity::{audit, inspect},
};
use std::fs;

fn rejects(source: &str, reason: &str) {
    let error = inspect(source).expect_err(source);
    assert!(error.contains(reason), "{source}\n{error}");
}

#[test]
fn join_aliases_across_files_and_report_both_locations() {
    let dir = std::env::temp_dir().join(format!("beauty-header-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    fs::create_dir(dir.join("workspace")).unwrap();
    fs::write(
        dir.join("pane.slint"),
        r#"import { PaneHeader as Bar } from "workspace/pane_header.slint";
component Pane inherits Rectangle {
    Bar {
        height: Look.header-height;
        border-radius: LiquidPrism.gpu ? Grid.u6 : 0px;
        backdrop-blur: LiquidPrism.gpu ? Grid.u5 : 0px;
    }
}"#,
    )
    .unwrap();
    fs::write(
        dir.join("workspace/pane_header.slint"),
        r#"export component PaneHeader inherits Rectangle {
    if root.frosted: Rectangle {
        x: root.glass-margin;
        y: Space.pin;
        width: Math.max(0px, parent.width - 2 * self.x);
        height: Math.max(0px, parent.height - 2 * self.y);
        border-radius: Grid.u6;
        border-width: Design.stroke;
    }
}"#,
    )
    .unwrap();
    let error = std::panic::catch_unwind(|| audit(&dir)).unwrap_err();
    fs::remove_dir_all(dir).unwrap();
    let diagnostic = error.downcast::<String>().unwrap();
    assert!(
        diagnostic.lines().any(|line| line.contains("pane.slint:3")
            && line.contains("inner decorative Rectangle")
            && line.contains("pane_header.slint:2")),
        "{diagnostic}"
    );
}

#[test]
fn single_chrome_owner_still_allows_small_controls() {
    for outer in ["border-radius", "border-width", "backdrop-blur"] {
        for inner in ["border-radius", "border-width", "backdrop-blur"] {
            let source=format!("component Card inherits Rectangle {{ Rectangle {{ width: 100%; height: parent.height; {inner}: Design.stroke; }} }}
                component Example inherits Rectangle {{ Card {{ {outer}: Grid.u6; }} }}");
            rejects(&source, "double chrome");
            inspect(&source.replace("Grid.u6", "0px")).unwrap();
            inspect(&source.replace("100%", "Grid.u12")).unwrap();
        }
    }
    for bad in [
        "border-radius: Design.card;",
        "width: parent.width - Space.normal;",
        "Rectangle { x: root.glass-margin; border-radius: Grid.u6; }",
    ] {
        rejects(
            &format!(
                "component Example inherits Rectangle {{ Rectangle {{height: Look.header-height; {bad} }} }}"
            ),
            "full-width header",
        );
    }
    inspect("component Example inherits Rectangle { Rectangle { height: Look.header-height; width: parent.width; border-radius: 0px; Rectangle { width: Grid.u16; border-radius: Design.chip; } } }").unwrap();
}

#[test]
fn no_badge_can_steer_an_icon() {
    let rail = include_str!("../../slint-app/ui/navrail.slint");
    inspect(rail).unwrap();
    let center = "(parent.width - self.width) / 2";
    rejects(
        &rail.replacen(
            center,
            &format!("{center} - (root.badge > 0 ? root.count-span - Grid.u7 : 0px)"),
            1,
        ),
        "badge-independent",
    );
    for (component, icon, axis, extent) in [
        ("RailButton", "RailIcon", "x", "width"),
        ("NavRail", "Image", "x", "width"),
        ("TabBar", "TabIcon", "y", "height"),
    ] {
        let centered = format!("(parent.{extent} - self.{extent}) / 2");
        let clean = format!(
            "component {component} inherits Rectangle {{ for item in root.items: {icon} {{ {axis}: {centered}; }} }}"
        );
        inspect(&clean).unwrap();
        for name in ["badge", "count", "count-span", "alert", "indirect-shift"] {
            rejects(
                &clean.replace(&centered, &format!("{centered} - item.{name}")),
                "badge-independent",
            );
        }
    }
}

#[test]
fn rail_uses_pairwise_centers_with_a_closed_half_pixel_bound() {
    let rail = Box2(10., 0., 56., 200.);
    let mut icons = RAIL_BADGES.map(|badge| (badge, Box2(28.5, 0., 19., 19.)));
    icons[1].1 = Box2(30., 40., 17., 17.);
    assert!(rail_aligned(rail, icons));
    icons[2].1.0 -= 0.01;
    assert!(!rail_aligned(rail, icons));
    for i in 0..4 {
        let mut sample = RAIL_BADGES.map(|badge| (badge, Box2(28.5, 0., 19., 19.)));
        sample[i].1.0 -= 2.;
        assert!(!rail_aligned(rail, sample));
        sample[i].1.0 = f32::NAN;
        assert!(!rail_aligned(rail, sample));
    }
    assert!(!rail_aligned(rail, [(0, Box2(28.5, 0., 19., 19.)); 4]));
}

#[test]
fn chrome_requires_bounded_weights_and_an_explicit_family() {
    let header = include_str!("../../slint-app/ui/workspace/pane_header.slint");
    inspect(header).unwrap();
    rejects(
        &header.replace(
            "font-size: Look.header-title-size;\n      font-weight: 600;",
            "font-size: Look.header-title-size;\n      font-weight: 700;",
        ),
        "font-weight <= 600",
    );
    for role in [
        "SheetHeader",
        "Sidebar",
        "NavRail",
        "TabBar",
        // A real shared pill: a made-up one is refused as a new kind of chip.
        "CheckPill",
        "Toolbar",
    ] {
        let source = format!(
            "component {role} inherits Rectangle {{ Text {{ text: root.title; font-family: Palette.chrome-family; font-weight: 600; }} }}"
        );
        inspect(&source).unwrap();
        inspect(&source.replace("600", "Design.weight")).unwrap();
        for heavy in ["601", "700", "800", "900", "root.active ? 700 : 500"] {
            rejects(&source.replace("600", heavy), "font-weight <= 600");
        }
        rejects(
            &source.replace("font-family: Palette.chrome-family;", ""),
            "font-family",
        );
        rejects(
            &source.replace("Palette.chrome-family", "Palette.body-family"),
            "font-family",
        );
    }
    let badge = "component RailButton inherits Rectangle { Text { text: root.badge; font-size: ChromeText.micro; font-weight: 700; } }";
    inspect(badge).unwrap();
    rejects(&badge.replace("root.badge", "root.title"), "font-weight");
    rejects(
        &badge.replace("ChromeText.micro", "ChromeText.body"),
        "font-weight",
    );
    inspect("component Message inherits Rectangle { Text { text: root.prose; font-family: Palette.body-family; font-weight: 800; } }").unwrap();
}

#[test]
fn ownership_is_a_root_binding_not_a_glass_mention() {
    let page = "export component NewScreen inherits Rectangle { background: Palette.screen; }";
    inspect(page).unwrap();
    for flat in [
        "Palette.window",
        "LiquidPrism.gpu ? Palette.window : Palette.window",
        "Palette.raised",
    ] {
        rejects(&page.replace("Palette.screen", flat), "unowned screen");
    }
    rejects(
        "export component NewPage inherits Rectangle { /* Palette.screen */ Rectangle { background: Palette.screen; } }",
        "unowned screen",
    );
    let routed = r#"component AppWindow inherits Window { if root.surface == "future": Future {} }
        component Future inherits Rectangle { background: Palette.window; }"#;
    rejects(routed, "unowned screen");
    inspect(&routed.replace("Palette.window", "Palette.screen")).unwrap();
    inspect("component HostDownPage inherits Rectangle { background: Palette.window; }").unwrap();
}
