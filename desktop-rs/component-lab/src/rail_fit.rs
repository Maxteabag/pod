//! Measure the real navigation items in a short window. Comparing the
//! global ink centroid cannot detect two buttons drawn on top of each other.
use super::*;
use beauty_compiler::geometry::{Box2, rail_targets};
use i_slint_core::{
    accessibility::AccessibleStringProperty as Property, item_tree::ItemRc, window::WindowInner,
};
use slint::platform::{PointerEventButton, WindowEvent};
use std::{cell::RefCell, collections::BTreeMap};

const PRIMARY: &[&str] = &[
    "chats",
    "search",
    "artifacts",
    "updates",
    "intentions",
    "dashboards",
    "teams",
    "organization",
];
const FOOTER: &[&str] = &["voice", "interaction-mode", "settings"];

fn items(keys: &[&str]) -> ModelRc<RailItem> {
    let fields = keys.iter().map(|&key| RailItem {
        id: key.into(),
        action: key.into(),
        action_kind: "surface".into(),
        icon_key: key.into(),
        accessible_id: format!("rail-{key}").into(),
        tip: key.into(),
        badge_kind: match key {
            "artifacts" => "artifacts",
            "updates" => "attention",
            "intentions" => "intentions",
            _ => "",
        }
        .into(),
        ..Default::default()
    });
    ModelRc::new(VecModel::from(fields.collect::<Vec<_>>()))
}

fn visible_label(item: &ItemRc) -> Option<String> {
    if !item.is_visible() {
        return None;
    }
    if let Some(text) = item.downcast::<i_slint_core::items::SimpleText>() {
        return Some(text.as_pin_ref().text().to_string());
    }
    if let Some(text) = item.downcast::<i_slint_core::items::ComplexText>() {
        return Some(text.as_pin_ref().text().to_string());
    }
    let mut child = item.first_child();
    while let Some(part) = child {
        if let Some(label) = visible_label(&part) {
            return Some(label);
        }
        child = part.next_sibling();
    }
    None
}

fn collect(item: ItemRc, boxes: &mut BTreeMap<String, Box2>) {
    let id = item
        .accessible_string_property(Property::Id)
        .unwrap_or_default();
    let name = if let Some(key) = id.strip_prefix("rail-") {
        Some(key)
    } else if item.accessible_string_property(Property::Label).as_deref() == Some("Host connection")
    {
        Some("host")
    } else {
        None
    };
    if let Some(name) = name {
        if let Some(value) = name.strip_prefix("count-") {
            let spoken = item.accessible_string_property(Property::Value);
            assert_eq!(
                spoken.as_deref().unwrap_or_default(),
                if value == "0" { "" } else { value },
                "accessible total for {name}"
            );
            let expected = match value.parse::<u32>().unwrap() {
                0 => None,
                1..=99 => Some(value),
                _ => Some("99+"),
            };
            assert_eq!(visible_label(&item).as_deref(), expected, "{name}");
        }
        let g = item.geometry();
        let p = item.map_to_window(g.origin);
        let rect = Box2(p.x, p.y, g.size.width, g.size.height);
        assert!(
            boxes.insert(name.to_owned(), rect).is_none(),
            "duplicate {name}"
        );
    }
    let mut child = item.first_child();
    while let Some(next) = child {
        child = next.next_sibling();
        collect(next, boxes);
    }
}

fn bounds(window: &LabWindow) -> BTreeMap<String, Box2> {
    let mut boxes = BTreeMap::new();
    collect(
        ItemRc::new_root(WindowInner::from_pub(window.window()).component()),
        &mut boxes,
    );
    boxes
}

fn press(sw: &MinimalSoftwareWindow, rect: Box2) {
    let position = slint::LogicalPosition::new(rect.0 + 0.5 * rect.2, rect.1 + 0.5 * rect.3);
    let button = PointerEventButton::Left;
    sw.dispatch_event(WindowEvent::PointerMoved { position });
    sw.dispatch_event(WindowEvent::PointerPressed { position, button });
    sw.dispatch_event(WindowEvent::PointerReleased { position, button });
    slint::platform::update_timers_and_animations();
}

fn capture(image: &RgbaImage, name: &str) {
    if let Some(folder) = std::env::var_os("CLARP_LAB_RAIL_EVIDENCE") {
        let dir = PathBuf::from(folder);
        std::fs::create_dir_all(&dir).unwrap();
        image.save(dir.join(format!("{name}.png"))).unwrap();
    }
}

fn check_frame(
    window: &LabWindow,
    sw: &Rc<MinimalSoftwareWindow>,
    order: &[&str],
    height: u32,
    id: &str,
) {
    let image = render_image(sw, 140, height, 2.);
    let scale = window.global::<Look>().get_unit();
    capture(&image, &format!("buttons-{id}-{height}-{scale}"));
    let boxes = bounds(window);
    let buttons: Vec<_> = order.iter().map(|&name| (name, boxes[name])).collect();
    if order.len() == 10 {
        eprintln!(
            "Short activity bar: Teams ends at {}, Voice begins at {}",
            boxes["teams"].bottom(),
            boxes["voice"].1
        );
    }
    rail_targets(Box2(42., 16., 56., height as f32 - 32.), &buttons)
        .unwrap_or_else(|e| panic!("rail in a {height}px window: {e}"));

    // In the centre of the rail, each glyph must paint visible ink, and
    // at least one whole scanline between successive actions must be clear.
    let bg = window.global::<Palette>().get_sunken();
    let paper = Rgba([bg.red(), bg.green(), bg.blue(), 255]);
    let mut previous = None;
    for (name, rect) in buttons {
        let y0 = (rect.1 * 2.).round() as u32;
        let y1 = (rect.bottom() * 2.).round() as u32;
        if let Some(bottom) = previous {
            assert!(
                (bottom..y0).any(|y| (122..158).all(|x| *image.get_pixel(x, y) == paper)),
                "{id} {height}px at {scale}: no clear line in {bottom}..{y0} before {name}"
            );
        }
        let ink = (y0..y1)
            .map(|y| {
                (122..158)
                    .filter(|&x| color_dist(*image.get_pixel(x, y), paper) > 80)
                    .count()
            })
            .sum::<usize>();
        assert!(ink >= 12, "{name}: only {ink} ink pixels");
        previous = Some(y1);
    }
}

#[test]
fn buttons_are_separate_and_reachable_even_when_all_modules_are_loaded() {
    let sw = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(LabPlatform { window: sw.clone() })).unwrap();
    let window = LabWindow::new().unwrap();
    let clicks = Rc::new(RefCell::new(Vec::new()));
    let record = clicks.clone();
    window.on_rail_activated(move |what| record.borrow_mut().push(what.to_string()));
    window.set_story("nav-rail".into());
    window.show().unwrap();
    let fixture = [
        "chats",
        "search",
        "artifacts",
        "updates",
        "dashboards",
        "teams",
    ];
    let base = [
        "new-chat",
        "chats",
        "search",
        "artifacts",
        "updates",
        "dashboards",
        "teams",
        "voice",
        "settings",
        "host",
    ];
    window.set_rail_primary(items(&fixture));
    window.set_rail_footer(items(&["voice", "settings"]));
    apply_theme(&window, "studio-dark");
    check_frame(&window, &sw, &base, 440, "short");
    window.set_rail_primary(items(PRIMARY));
    window.set_rail_footer(items(FOOTER));
    let full = [&["new-chat"][..], PRIMARY, FOOTER, &["host"]].concat();
    for theme in clarp_core::reading_theme::themes() {
        let id = theme["id"].as_str().unwrap();
        apply_theme(&window, id);
        window.global::<ChatLook>().set_reduced_motion(true);
        for (height, unit) in [(440, 1.), (440, 1.8), (540, 1.25), (850, 1.)] {
            window.global::<Look>().set_unit(unit);
            check_frame(&window, &sw, &full, height, id);
        }
    }
    let _ = render_image(&sw, 140, 440, 2.);
    let boxes = bounds(&window);
    for &name in &full {
        press(&sw, boxes[name]);
    }
    assert_eq!(clicks.take(), full);
    // A window too short for the minimum target size must allow scrolling
    // to both ends. A later resize releases the scroll offset.
    capture(&render_image(&sw, 140, 270, 2.), "short-top");
    let original = bounds(&window);
    assert!(original["host"].bottom() > 254.);
    let position = slint::LogicalPosition::new(70., 150.);
    sw.dispatch_event(WindowEvent::PointerMoved { position });
    sw.dispatch_event(WindowEvent::PointerScrolled {
        position,
        delta_x: 0.,
        delta_y: -500.,
    });
    capture(&render_image(&sw, 140, 270, 2.), "short-bottom");
    let scrolled = bounds(&window);
    assert!(scrolled["host"].bottom() <= 254.);
    assert_eq!(original["new-chat"].1, scrolled["new-chat"].1);
    press(&sw, scrolled["host"]);
    assert_eq!(clicks.take(), ["host"]);
    sw.dispatch_event(WindowEvent::PointerExited);
    let _ = render_image(&sw, 140, 730, 2.);
    check_frame(&window, &sw, &full, 730, "restored");
}

#[test]
fn wide_counts_leave_all_four_tiles_visible() {
    let sw = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(LabPlatform { window: sw.clone() })).unwrap();
    let window = LabWindow::new().unwrap();
    window.set_story("nav-rail".into());
    // The real Artifacts role stays bare even with a six-digit library.
    // Use the same glyph on a passive feed to exercise displayed totals.
    let counts = [0, 12, 99, 100, 314, 100_000];
    let library_total = 100_000;
    window.set_rail_artifacts(library_total);
    let icons = counts.map(|badge| RailItem {
        icon_key: "artifacts".into(),
        accessible_id: format!("rail-count-{badge}").into(),
        badge_kind: if badge == 0 { "artifacts" } else { "other" }.into(),
        // Neither the library total nor a generic fallback may leak through.
        badge: if badge == 0 { library_total } else { badge },
        tip: if badge == 0 { "Artifacts" } else { "Items" }.into(),
        ..Default::default()
    });
    window.set_rail_primary(ModelRc::new(VecModel::from(icons.to_vec())));
    window.show().unwrap();
    for theme in clarp_core::reading_theme::themes() {
        let id = theme["id"].as_str().unwrap();
        apply_theme(&window, id);
        for scale in [1., 1.8] {
            window.global::<Look>().set_unit(scale);
            let image = render_image(&sw, 140, 440, 2.);
            capture(&image, &format!("{id}-{scale}"));
            let boxes = bounds(&window);
            let top = |n| {
                let r = boxes[&format!("count-{n}")];
                ((r.1 + r.3 * 0.5) * 2.).round() as u32 - 16
            };
            for n in &counts[1..] {
                let bare = top(0);
                let badged = top(*n);
                // A wider badge may shift the icon left, but cannot erase
                // any of the reference's top-right tile or any other edge.
                let found = (0..=20).any(|dx| {
                    (0..32).all(|dy| {
                        (124..156).all(|x| {
                            image.get_pixel(x, bare + dy) == image.get_pixel(x - dx, badged + dy)
                        })
                    })
                });
                assert!(
                    found,
                    "{id} at {scale}: count {n} covers part of the Artifacts glyph"
                );
                let color = window.global::<Palette>().get_count_text();
                let ink = Rgba([color.red(), color.green(), color.blue(), 255]);
                let y = (boxes[&format!("count-{n}")].1 * 2.).round() as u32;
                let painted = (y + 10..y + 38)
                    .map(|py| {
                        (154..186)
                            .filter(|&x| color_dist(*image.get_pixel(x, py), ink) < 72)
                            .count()
                    })
                    .sum::<usize>();
                assert!(
                    painted >= 12,
                    "{id}/{scale}: count {n} missing visible digits"
                );
            }
        }
    }
    let boxes = bounds(&window);
    for (n, expected) in [
        (0, "Artifacts"),
        (99, "Items"),
        (100, "Items · 100"),
        (314, "Items · 314"),
        (100_000, "Items · 100000"),
    ] {
        let rect = boxes[&format!("count-{n}")];
        sw.dispatch_event(WindowEvent::PointerMoved {
            position: slint::LogicalPosition::new(70., rect.1 + rect.3 / 2.),
        });
        let _ = render_image(&sw, 140, 440, 2.);
        assert_eq!(
            window.global::<TooltipState>().get_text().as_str(),
            expected
        );
    }
}

#[test]
fn a_visible_selection_survives_shrinking_the_rail() {
    let sw = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(LabPlatform { window: sw.clone() })).unwrap();
    let window = LabWindow::new().unwrap();
    window.set_story("nav-rail".into());
    window.set_rail_primary(items(PRIMARY));
    window.set_rail_footer(items(FOOTER));
    window.set_rail_surface("organization".into());
    apply_theme(&window, "studio-dark");
    window.global::<ChatLook>().set_reduced_motion(true);
    window.show().unwrap();
    let show = |height| {
        render_image(&sw, 140, height, 2.);
        render_image(&sw, 140, height, 2.)
    };
    let start = 16. + window.global::<Look>().get_header_height();
    show(440);
    assert!(bounds(&window)["organization"].bottom() <= 424.);
    capture(&show(270), "selected-last");
    let active = bounds(&window)["organization"];
    assert!(
        active.1 >= start && active.bottom() <= 254.,
        "selected organization {active:?} moved out of view on resize"
    );
    let scroll = |dy| {
        let position = slint::LogicalPosition::new(70., 150.);
        sw.dispatch_event(WindowEvent::PointerMoved { position });
        sw.dispatch_event(WindowEvent::PointerScrolled {
            position,
            delta_x: 0.,
            delta_y: dy,
        });
    };
    scroll(500.);
    show(270);
    assert!(bounds(&window)["chats"].1 >= start);
    window.set_rail_surface("chats".into());
    show(270);
    scroll(-500.);
    show(270);
    assert!(bounds(&window)["host"].bottom() <= 254.);
    show(280);
    assert!(
        bounds(&window)["chats"].1 < start,
        "manual scroll lost on resize"
    );
    window.set_rail_surface("search".into());
    capture(&show(280), "selected-search");
    assert!(bounds(&window)["search"].1 >= start);
}
