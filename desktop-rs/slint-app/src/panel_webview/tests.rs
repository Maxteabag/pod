use super::*;

#[test]
fn preview_bounds_usability_and_diff() {
    assert!(!PreviewBounds::default().is_usable());
    assert!(!PreviewBounds { x: 0.0, y: 0.0, width: 10.0, height: 100.0 }.is_usable());
    let a = PreviewBounds { x: 600.0, y: 72.0, width: 480.0, height: 700.0 };
    let b = PreviewBounds { x: 600.4, y: 72.2, width: 480.0, height: 700.0 };
    let c = PreviewBounds { x: 610.0, y: 72.0, width: 470.0, height: 700.0 };
    assert!(a.is_usable());
    assert!(!a.differs_from(b));
    assert!(a.differs_from(c));
}

#[test]
fn a_page_makes_room_for_the_bar_of_a_call_and_for_whoever_calls() {
    let page = PreviewBounds { x: 0.0, y: 81.0, width: 1280.0, height: 719.0 };
    let stands = |height: f64| PreviewBounds { x: 430.0, y: 8.0, width: 420.0, height };
    assert_eq!(page.below(PreviewBounds::default()), page, "there is no call");
    assert_eq!(page.below(stands(50.0)), page, "the bar ends above it");
    let cut = page.below(stands(170.0));
    assert_eq!(cut, PreviewBounds { y: 186.0, height: 614.0, ..page }, "it goes on below the card");
    let docked = PreviewBounds { x: 850.0, width: 430.0, ..page };
    assert_eq!(docked.below(stands(170.0)), docked, "it stands beside them");
    assert!(!PreviewBounds { height: 100.0, ..page }.below(stands(170.0)).is_usable(), "a low one has no room left");

    let pixels = |bounds: PreviewBounds| to_physical_bounds(bounds, 1.5, 1920, 1200);
    assert!(pixels(page).meets(pixels(stands(170.0))) && pixels(stands(170.0)).meets(pixels(page)));
    for clear in [cut, docked, PreviewBounds::default()] {
        assert!(!pixels(clear).meets(pixels(stands(170.0))), "nothing of {clear:?} covers the card");
    }
    assert!(!pixels(page).meets(pixels(PreviewBounds::default())), "nor is anything covered that is not there");
}

#[test]
fn physical_bounds_scales_logical_coords_by_ui_and_dpi_scale() {
    // 1440x900 window at default uiScale = 1.15 -> logical 1252.17 x 782.61
    let docked = PreviewBounds { x: 776.0, y: 87.0, width: 476.0, height: 696.0 };
    let phys = to_physical_bounds(docked, 1.15, 1440, 900);
    assert_eq!(phys, PhysicalBounds { x: 892, y: 100, width: 548, height: 800 });

    // Fullscreen at uiScale = 1.15 fills the exact physical width and clamps height cleanly.
    let full = PreviewBounds { x: 0.0, y: 87.0, width: 1252.2, height: 695.7 };
    let phys_full = to_physical_bounds(full, 1.15, 1440, 900);
    assert_eq!(phys_full, PhysicalBounds { x: 0, y: 100, width: 1440, height: 800 });

    // HiDPI 1.5x monitor * 1.15 uiScale = 1.725 on 1920x1200.
    let hidpi = PreviewBounds { x: 0.0, y: 80.0, width: 1113.04, height: 615.65 };
    let phys_hidpi = to_physical_bounds(hidpi, 1.725, 1920, 1200);
    assert_eq!(phys_hidpi, PhysicalBounds { x: 0, y: 138, width: 1920, height: 1062 });
}

#[test]
fn physical_bounds_rejects_unusable_and_clamps_overflow() {
    assert_eq!(to_physical_bounds(PreviewBounds::default(), 1.15, 1440, 900), PhysicalBounds::default());
    let overflow = PreviewBounds { x: 1000.0, y: 700.0, width: 800.0, height: 500.0 };
    let phys = to_physical_bounds(overflow, 1.15, 1440, 900);
    assert_eq!(phys.x, 1150);
    assert_eq!(phys.y, 805);
    assert_eq!(phys.x as u32 + phys.width, 1440);
    assert_eq!(phys.y as u32 + phys.height, 900);
}

#[test]
fn overlay_coverage_rules_hide_native_webview() {
    assert!(!is_covered("", false, "chats", false, false));
    assert!(!is_covered("report", false, "chats", false, false));
    assert!(is_covered("help", false, "chats", false, false));
    assert!(is_covered("connection", false, "chats", false, false));
    assert!(is_covered("", true, "chats", false, false));
    assert!(is_covered("", false, "settings", false, false));
    assert!(is_covered("", false, "chats", true, false));
    assert!(is_covered("", false, "chats", false, true));
}

#[test]
fn zoom_clamping_and_linux_hidpi_ratio() {
    assert_eq!(clamp_zoom(0.1), 0.5);
    assert_eq!(clamp_zoom(5.0), 3.0);
    assert_eq!(clamp_zoom(f64::NAN), 1.0);
    assert!((effective_linux_zoom(1.0, 1.0, 1) - 1.0).abs() < 1e-6);
    assert!((effective_linux_zoom(1.2, 1.0, 1) - 1.2).abs() < 1e-6);
    assert!((effective_linux_zoom(1.0, 1.5, 1) - 1.5).abs() < 1e-6);
    assert!((effective_linux_zoom(1.2, 1.5, 1) - 1.8).abs() < 1e-6);
}

#[test]
fn child_geometry_clips_both_edges_and_preserves_the_native_dpi_units() {
    let stage = PreviewBounds { x: -10.0, y: 12.0, width: 110.0, height: 80.0 };
    // On Retina, Wry divides these pixels by the backing scale of 2,
    // leaving the user zoom of 1.25 in the AppKit point rectangle.
    assert_eq!(
        to_physical_bounds(stage, 2.0 * 1.25, 400, 300),
        PhysicalBounds { x: 0, y: 30, width: 250, height: 200 },
    );
    // WebView2 consumes the physical rectangle directly on a 150% monitor.
    assert_eq!(
        to_physical_bounds(stage, 1.5 * 1.25, 400, 160),
        PhysicalBounds { x: 0, y: 23, width: 188, height: 137 },
    );
    let offscreen = PreviewBounds { x: 800.0, ..stage };
    assert!(!to_physical_bounds(offscreen, 1.5, 400, 300).is_usable());
}


#[test]
fn player_navigation_is_limited_to_the_issued_page() {
    let page = "http://127.0.0.1:19283/player/visit";
    assert!(super::player_navigation(page, page));
    for target in [
        "http://127.0.0.1:19283/player/other",
        "http://127.0.0.1:19283/player/visit?token=other",
        "http://127.0.0.1:19283/media/visit",
        "http://127.0.0.1:19284/player/visit",
        "https://other.invalid/",
        "file:///tmp/clip.mp4",
        "javascript:void(0)",
    ] {
        assert!(!super::player_navigation(target, page), "{target}");
    }
}
