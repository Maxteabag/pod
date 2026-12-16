//! `--check avatars --out DIR`: agent portraits are drawn at the device
//! size they are shown at, with soft (antialiased) round edges, in two
//! themes, multiple device scales and all three avatar sizes: the explorer,
//! the compact explorer, a pair room and the profile header. Inspect the
//! Story stroke for each shape and density in both sidebar layouts at 1x.
//! Each stage saves the window and a zoomed crop of Rachel's and Mike's
//! portraits (`avatars-STAGE-NAME-zoom.png`) to look at the edges by eye.
//! Needs the fake Host (Rachel's portrait is a flat blue, so its edge can
//! be measured; Mike gets a real one).

mod group;
mod zen;

use std::time::Duration;

use beauty_compiler::{geometry::Box2, grammar::Avatar};
use serde_json::json;
use slint::{ComponentHandle, Model};

use super::{Rect, Stage, check, control, run_stages, shot};
use crate::ProfileBridge;

/// The default (medium) sizes, in logical pixels: explorer row, compact
/// row and profile header.
const ROW: f32 = 52.0;
const COMPACT: f32 = 40.0;
/// The large sizes.
const LARGE_ROW: f32 = 60.0;
const LARGE_COMPACT: f32 = 48.0;
const LARGE_CARD: f32 = 48.0;
/// How long a stage waits for what the new size or scale should bring,
/// before it measures anyway (and fails, if it never came).
const SETTLE: Duration = Duration::from_millis(2500);

fn side(logical: f32, scale: f32) -> u32 {
    (logical * scale).round() as u32
}

fn scale(window: &crate::AppWindow) -> f32 {
    window.window().scale_factor()
}

fn row_portrait(window: &crate::AppWindow, session: &str) -> u32 {
    window.get_chats().iter().find(|r| r.session == session).map_or(0, |r| r.portrait.size().width)
}

/// When the large UI scale puts all four actions on one line, the
/// narrower layout must stay left-aligned and leave the last target free.
fn check_front_desk() {
    use i_slint_backend_testing::ElementQuery;
    let Some(window) = crate::window() else { return };
    let targets = ["decisions", "watch", "copy", "focus"].map(|action| {
        let id = format!("front-desk-{action}");
        ElementQuery::from_root(&window)
            .match_predicate(move |e| e.accessible_id().is_some_and(|s| s == id.as_str()))
            .find_first().map(|e| super::rect(&e)).unwrap_or_default()
    });
    check(targets.iter().all(|r| r.2 >= 20.0 && r.3 >= 20.0) && targets.windows(2).all(|pair| {
        let (a,b) = (pair[0],pair[1]);
        a.0 + a.2 <= b.0 + 0.5 || a.1 + a.3 <= b.1 + 0.5
    }), &format!("four separate Front desk targets at large scale: {targets:?}"));
}

/// The drawn avatar named `name` (an image with that label) that is
/// `logical` px wide, in logical pixels.
fn avatar(name: &str, logical: f32) -> Option<Rect> {
    use i_slint_backend_testing::{AccessibleRole, ElementQuery};
    let (window, name) = (crate::window()?, name.to_owned());
    ElementQuery::from_root(&window)
        .match_predicate(move |e| e.accessible_role() == Some(AccessibleRole::Image) && e.accessible_label().is_some_and(|l| l == name.as_str()))
        .find_all()
        .into_iter()
        .map(|e| super::rect(&e))
        .find(|r| (r.2 - logical).abs() < 1.5 && r.2 == r.3)
}

/// How many pixels of the drawn avatar in `bounds` (device pixels) blend
/// its flat colour with what is behind it: an antialiased circle has about
/// one per pixel of its outline, an aliased one almost none.
fn blends(frame: &image::RgbaImage, bounds: (u32, u32, u32)) -> usize {
    let (x0, y0, size) = bounds;
    let at = |x: u32, y: u32| frame.get_pixel((x0 + x).min(frame.width() - 1), (y0 + y).min(frame.height() - 1)).0;
    let (outside, inside) = (at(0, 0), at(size / 2, size / 2));
    let channel = (0..3).max_by_key(|c| (i32::from(inside[*c]) - i32::from(outside[*c])).abs()).unwrap_or(0);
    let span = f32::from(inside[channel]) - f32::from(outside[channel]);
    if span.abs() < 40.0 {
        return 0;
    }
    let mut count = 0;
    for y in 0..size {
        for x in 0..size {
            let t = (f32::from(at(x, y)[channel]) - f32::from(outside[channel])) / span;
            if (0.08..0.92).contains(&t) {
                count += 1;
            }
        }
    }
    count
}

// The accent colour can be mint, cyan or even neutral. Sample the live
// theme instead of inferring its role from the strongest colour channel.
fn accent_pixel(frame: &image::RgbaImage, x: u32, y: u32, color: slint::Color) -> bool {
    frame.get_pixel_checked(x, y).is_some_and(|p| {
        p[0].abs_diff(color.red()) <= 8 && p[1].abs_diff(color.green()) <= 8 && p[2].abs_diff(color.blue()) <= 8
    })
}

/// A busy agent without a Story may tint its name, but never its ring.
fn accent_ring_pixels(frame: &image::RgbaImage, bounds: (u32, u32, u32), scale: f32, color: slint::Color) -> usize {
    let (x0, y0, size) = bounds;
    let cx = x0 as f32 + size as f32 / 2.0;
    let cy = y0 as f32 + size as f32 / 2.0;
    let inner = size as f32 / 2.0 + (1.0 * scale);
    let outer = size as f32 / 2.0 + (3.5 * scale);
    let pad = outer.ceil() as u32 + 1;
    let min_x = (cx as u32).saturating_sub(pad);
    let max_x = ((cx as u32) + pad).min(frame.width().saturating_sub(1));
    let min_y = (cy as u32).saturating_sub(pad);
    let max_y = ((cy as u32) + pad).min(frame.height().saturating_sub(1));
    let mut count = 0;
    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let dist = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
            if dist >= inner && dist <= outer && accent_pixel(frame, x, y, color) {
                count += 1;
            }
        }
    }
    count
}

/// Saves the window and zoomed crops of the named avatars; returns the
/// frame and the device box of the first one found.
fn capture(out: &str, stage: &str, window: &crate::AppWindow, names: &[&str], logical: f32) -> Option<(image::RgbaImage, (u32, u32, u32))> {
    let name = format!("avatars-{stage}");
    // Filtered runs still check every live frame. Never read an old
    // screenshot when this stage was not requested for export.
    let export = super::shot_requested(&name);
    let frame = if export {
        shot(out, &name);
        image::open(format!("{out}/{name}.png")).ok()?.to_rgba8()
    } else {
        image::DynamicImage::ImageRgb8(crate::headless::frame_rgb()).into_rgba8()
    };
    let scale = scale(window);
    let mut first = None;
    for who in names {
        // Before avatars were images, the explorer row's left end.
        let found = avatar(who, logical);
        let (x, y, w) = found.or_else(|| super::explorer_row(who).map(|r| (r.0 + 8.0, r.1 + 8.0, 40.0, 40.0))).map(|r| (r.0, r.1, r.2))?;
        let device = ((x * scale).round() as u32, (y * scale).round() as u32, (w * scale).round() as u32);
        if export {
            // Include the complete Story stroke and the clear strip beyond it at any DPI.
            let margin = side(6., scale);
            let (cx, cy) = (device.0.saturating_sub(margin), device.1.saturating_sub(margin));
            let crop = image::imageops::crop_imm(&frame, cx, cy, device.2 + 2 * margin, device.2 + 2 * margin).to_image();
            let zoom = image::imageops::resize(&crop, crop.width() * 6, crop.height() * 6, image::imageops::FilterType::Nearest);
            if let Err(error) = zoom.save(format!("{out}/avatars-{stage}-{}-zoom.png", who.to_lowercase().replace([' ', '&'], ""))) {
                check(false, &format!("saved the zoomed crop of {who}: {error}"));
            }
        }
        if first.is_none() && found.is_some() {
            first = Some(device);
        }
    }
    first.map(|bounds| (frame, bounds))
}

/// Rachel's explorer portrait is `logical` px at this scale, and drawn with
/// soft edges.
fn measure(out: &str, stage: &str, window: &crate::AppWindow, logical: f32) {
    let scale = scale(window);
    let want = side(logical, scale);
    let got = row_portrait(window, "rachel");
    check(got == want, &format!("{stage}: Rachel's portrait is made at its device size, {want} px ({logical} px at {scale}x): {got} px"));
    match capture(out, stage, window, &["Rachel", "Mike"], logical) {
        Some((frame, bounds)) => {
            check(bounds.2.abs_diff(want) <= 1, &format!("{stage}: and drawn {want} px wide: {} px", bounds.2));
            let soft = blends(&frame, bounds);
            check(soft as f32 >= 1.5 * bounds.2 as f32, &format!("{stage}: its round edge is antialiased ({soft} blended pixels round {} px)", bounds.2));
        }
        None => check(false, &format!("{stage}: Rachel's avatar is an image in the explorer")),
    }
}

fn change_setting(window: &crate::AppWindow, id: &str) {
    if let Some(app) = crate::app() {
        crate::settings_view::change(&app, window, id, 1);
    }
}

/// A row can clip a correctly rasterized mask. Check the portrait against
/// the actual row clip and both pixels of the painted ring on every axis.
fn story_edges(out: &str, stage: &str, window: &crate::AppWindow, logical: f32, shape: Avatar) {
    let Some((left, top, width, height)) = super::explorer_row("Rachel") else {
        return check(false, &format!("{stage}: missing sidebar row"));
    };
    let Some((frame, (x, y, size))) = capture(out, stage, window, &["Rachel"], logical) else {
        return check(false, &format!("{stage}: missing sidebar portrait"));
    };
    let clearance = [
        x as f32 - left,
        y as f32 - top,
        left + width - (x + size) as f32,
        top + height - (y + size) as f32,
    ];
    // Three pixels of outset and two clear pixels beyond the inside
    // border. Device positions in capture() round to the nearest pixel.
    let needed = 3. + window.global::<crate::Design>().get_stroke() + 2.;
    check(clearance.iter().all(|&gap| gap + 0.5 >= needed), &format!("{stage}: room for the entire Story ring on all sides {clearance:?}"));
    let color = window.global::<crate::Palette>().get_accent();
    let ink = |x, y| accent_pixel(&frame, x, y, color);
    let (cx, cy) = (x + size / 2, y + size / 2);
    let design = window.global::<crate::Design>();
    if design.get_borderless() && design.get_ruled() {
        // The selected fill must span both sides of the portrait.
        // Leave the Story silhouette alone and reject any leading dot.
        let selected = !window.get_sidebar_focused()
            && window.get_chats().iter().any(|r| r.session == "rachel" && r.selected && !r.busy);
        let start = left.round() as u32;
        let end = (left + width).round() as u32;
        let fill = window.global::<crate::Palette>().get_control();
        let leading = start..x.saturating_sub(3);
        let clean = leading.len() >= 2 && leading.clone().all(|col| {
            (cy - 4..=cy + 4).all(|line| accent_pixel(&frame, col, line, fill))
        });
        let filled = (end - 32..end - 12).all(|col| accent_pixel(&frame, col, cy, fill));
        check(selected && clean && filled,
            &format!("{stage}: selected fill on both sides, no leading mark {leading:?}, clean {clean}, filled {filled}"));
    }
    let edges = [2, 3].map(|d| [
        ink(x.saturating_sub(d), cy), ink(cx, y.saturating_sub(d)),
        ink(x + size + d - 1, cy), ink(cx, y + size + d - 1),
    ]);
    check(edges.iter().flatten().all(|&painted| painted), &format!("{stage}: full Story stroke on left, top, right and bottom {edges:?}"));

    // A round ring would also pass at the four midpoints. Check the rest
    // of the requested silhouette, excluding only antialiased edge pixels.
    let mask = clarp_core::media::shaped_ring(size + 6, 2., shape);
    let missing = mask.enumerate_pixels().filter(|(dx, dy, pixel)| {
        pixel[3] == 255 && !ink(x.saturating_sub(3) + dx, y.saturating_sub(3) + dy)
    }).count();
    check(missing == 0, &format!("{stage}: {shape:?} ring missing {missing} opaque pixels"));
}

fn disclosure(stage: &str, window: &crate::AppWindow) -> Option<Rect> {
    let element = |id| super::native_ui_checks::element(id).as_ref().map(super::rect);
    let box_of = |(x, y, w, h): Rect| Box2(x, y, w, h);
    let row = super::explorer_row("Rachel")?;
    let face = element("sidebar-avatar:rachel")?;
    let fold = element("fold-helpers:rachel")?;
    let outset = window.global::<crate::AvatarArt>().get_ring_outset();
    check(box_of(row).portrait_disclosure(box_of(face), box_of(fold), outset, scale(window)),
          &format!("{stage}: helper toggle {fold:?} clears portrait {face:?} and {outset}px ring inside {row:?}"));
    Some(fold)
}

fn story_case(out: String, theme: &'static str, shape: Avatar, compact: bool, density: &'static str, pad: f32, grouped: bool) -> Stage {
    let logical = if compact { LARGE_COMPACT } else { LARGE_ROW };
    let prefix = if grouped { "group" } else { "story" };
    let stage = format!("{prefix}-{theme}-{}-{density}", if compact { "compact" } else { "expanded" });
    let mut started = false;
    let mut ready = None;
    ("story edges", Box::new(move |app, window, _| {
        if !started {
            app.engine.borrow_mut().set_reading_theme(theme);
            let app = super::app_now();
            if window.get_explorer_compact() != compact {
                crate::look::set_pref(&app, window, "compactexplorer", if compact { "on" } else { "off" });
            }
            crate::look::set_pref(&app, window, "density", density);
            started = true;
            return false;
        }
        let ringed = window.get_chats().iter().any(|r| {
            r.session == "rachel" && r.story_unseen && r.portrait.size().width == logical as u32
                && (!grouped || r.fold_count > 0)
        });
        if !ringed || scale(window) != 1. || window.get_explorer_compact() != compact
            || window.global::<crate::Look>().get_density_pad() != pad || app.engine.borrow().reading_theme() != theme
        {
            return false;
        }
        // save_frame reads the last painted frame, which can still predate the new data.
        let frame = crate::headless::frames_drawn();
        if frame == *ready.get_or_insert(frame) {
            return false;
        }
        story_edges(&out, &stage, window, logical, shape);
        if grouped {
            check(disclosure(&stage, window).is_some(), &format!("{stage}: the group exposes a fold target and portrait"));
        }
        true
    }))
}

// The pinned chat and the keyboard cursor can be different rows.
// Standard mode must not retain a leading mark even with list focus.
fn selection_cursor(out: &str, stages: &mut Vec<Stage>) {
    for mode in ["keyboard", "standard"] {
        let folder = out.to_owned();
        stages.push(("start on selected chat", Box::new(move |_, window, _| {
            crate::look::set_pref(&super::app_now(), window, "interactionmode", mode);
            window.invoke_focus_sidebar();
            window.set_sidebar_cursor("rachel".into());
            true
        })));
        stages.push(("cursor on the selected chat", Box::new(move |_, window, elapsed| {
            if elapsed < Duration::from_millis(500) || !window.get_sidebar_focused()
                || window.get_sidebar_cursor() != "rachel" { return false; }
            let Some((x, y, width, height)) = super::explorer_row("Rachel") else { return false; };
            let frame = crate::headless::frame_rgb();
            let cy = (y + height / 2.).round() as u32;
            let fill = window.global::<crate::Palette>().get_control();
            let under = frame.get_pixel((x + width - 28.).round() as u32, cy);
            check(under[0].abs_diff(fill.red()) <= 5 && under[1].abs_diff(fill.green()) <= 5
                && under[2].abs_diff(fill.blue()) <= 5, &format!("{mode}: moving the cursor onto the open chat keeps its selected fill"));
            let focus = window.global::<crate::Palette>().get_focus();
            let lead = frame.get_pixel(x.round() as u32 + 1, cy);
            let marked = lead[0].abs_diff(focus.red()) <= 5 && lead[1].abs_diff(focus.green()) <= 5
                && lead[2].abs_diff(focus.blue()) <= 5;
            check(marked == (mode == "keyboard"), &format!("{mode}: cursor on the open chat is keyboard-only"));
            window.set_sidebar_cursor("mike".into());
            true
        })));
        stages.push(("selection and cursor paint", Box::new(move |_, window, elapsed| {
            if elapsed < Duration::from_millis(600) || !window.get_sidebar_focused()
                || window.get_sidebar_cursor() != "mike" { return false; }
            let Some((x, y, _, h)) = super::explorer_row("Mike") else { return false; };
            let Some((left, top, _, height)) = super::explorer_row("Rachel") else { return false; };
            let keyboard = mode == "keyboard";
            let palette = window.global::<crate::Palette>();
            let frame = crate::headless::frame_rgb();
            let painted = |x: f32, y: f32, color: slint::Color| {
                frame.get_pixel_checked(x.round() as u32, y.round() as u32).is_some_and(|p|
                    p[0].abs_diff(color.red()) <= 5 && p[1].abs_diff(color.green()) <= 5
                        && p[2].abs_diff(color.blue()) <= 5)
            };
            let stroke = [-8., 0., 8.].map(|dy| painted(x + 1., y + h / 2. + dy, palette.get_focus()));
            let no_accent = (0..3).all(|dx| !painted(x + dx as f32, y + h / 2., palette.get_accent()));
            check(window.global::<crate::Look>().get_keyboard_focus() == keyboard
                && stroke == [keyboard; 3] && (keyboard || no_accent), &format!("{mode}: separate keyboard cursor on Mike {stroke:?}"));
            let selected = window.get_chats().iter().any(|r| r.session == "rachel" && r.selected);
            check(selected && painted(left + 1., top + height / 2., palette.get_control()),
                &format!("{mode}: Rachel remains selected by fill alone"));
            shot(&folder, &format!("selection-{mode}"));
            true
        })));
    }
}

fn story_stages(out: &str, stages: &mut Vec<Stage>) {
    stages.push(("new story", Box::new(|app, window, _| {
        crate::profile_view::close(app, window);
        crate::platform::desktop::set_ui_scale(1.0);
        let story = json!({"artifacts": [{"artifact_id": "ring", "type": "story", "session": "rachel",
            "title": "New story", "updated_at": chrono::Utc::now().timestamp_millis()}]});
        check(control("/__control/artifacts", &story).is_ok(), "Rachel publishes a Story");
        app.engine.borrow_mut().load_stories();
        true
    })));
    // Each theme uses the tightest rhythm, with a different silhouette.
    for (theme, shape) in [("cyber-terminal", Avatar::Tile), ("tokyo-neon", Avatar::Soft), ("hacker", Avatar::Round)] {
        for compact in [true, false] {
            for (density, pad) in [("compact", -4.), ("comfortable", 0.), ("spacious", 5.)] {
                stages.push(story_case(out.to_owned(), theme, shape, compact, density, pad, false));
            }
        }
    }
    // Leave the list cursor so the test sees just the selected fill.
    // Return focus to the composer after leaving the pair-room list.
    stages.push(("idle chat with an active Story", Box::new(|app, window, _| {
        if window.get_sidebar_focused() {
            app.focus_composer();
            return false;
        }
        true
    })));
    for theme in ["zen-dark", "zen-light"] {
        stages.push(story_case(out.to_owned(), theme, Avatar::Round, true, "compact", -4., false));
        for dpi in [0.5, 1.15] {
            stages.push(zen::fractional(out.to_owned(), theme, dpi));
        }
        stages.push(("restore the Story scale", Box::new(|_, window, _| {
            if scale(window) != 1. {
                crate::platform::desktop::set_ui_scale(1.);
                return false;
            }
            row_portrait(window, "rachel") == LARGE_COMPACT as u32
        })));
    }
    selection_cursor(out, stages);
    // A helper disclosure shares the live row with the Story. A correct
    // mask can still be covered by the later button in the scene graph.
    stages.push(("add a helper under the Story", Box::new(|_, window, _| {
        window.invoke_choose_scope("all".into());
        let helper = json!({"session":"mike", "set":{"role":"helper","parent_agent_id":"a1","helper_state":"working"}});
        check(control("/__control/agent", &helper).is_ok(), "Mike joins Rachel's row as a helper");
        true
    })));
    for (theme, shape) in [("cyber-terminal", Avatar::Tile), ("tokyo-neon", Avatar::Soft), ("hacker", Avatar::Round)] {
        for compact in [true, false] {
            stages.push(story_case(out.to_owned(), theme, shape, compact, "compact", -4., true));
        }
    }
}

// Change the preference while the list is already compact. Both the
// sidebar and the decoder must resize without waiting for a roster event.
fn compact_size(out: String, previous: f32, logical: f32, stage: &'static str) -> Stage {
    let mut changed = None;
    (stage, Box::new(move |_, window, elapsed| {
        let Some(start) = changed else {
            let width = window.get_explorer_compact_width();
            change_setting(window, "avatar-size");
            let updated = window.get_explorer_compact_width();
            check((updated - width - (logical - previous)).abs() < 0.5,
                &format!("{stage}: compact sidebar resizes immediately from {width} to {updated} for {previous} to {logical}"));
            changed = Some(elapsed);
            return false;
        };
        let want = side(logical, scale(window));
        let ready = ["rachel", "mike"].iter().all(|id| row_portrait(window, id) == want);
        if elapsed - start < Duration::from_millis(500) || (!ready && elapsed - start < SETTLE) {
            return false;
        }
        check(ready && window.get_explorer_compact(), &format!("{stage}: both portraits reach {want} device pixels"));
        measure(&out, stage, window, logical);
        true
    }))
}

pub fn avatars_check(out: String) {
    let o = |n: usize| (0..n).map(|_| out.clone()).collect::<Vec<_>>();
    let [o1, o2, o3, o4, o5, o6, o7, o8, o9] = <[String; 9]>::try_from(o(9)).expect("nine");
    // Frames drawn when the monitor's scale last changed.
    let frames = std::rc::Rc::new(std::cell::Cell::new(0u64));
    let frames2 = std::rc::Rc::new(std::cell::Cell::new(0u64));
    let (frames_seen, frames2_at) = (frames.clone(), frames2.clone());
    let mut stages: Vec<Stage> = vec![
        ("live", Box::new(|app, window, _| {
            let sessions: Vec<String> = window.get_chats().iter().map(|r| r.session.to_string()).collect();
            if app.engine.borrow().connection_state() != "live" || !sessions.iter().any(|s| s == "mike") {
                return false;
            }
            app.engine.borrow_mut().set_reading_theme("paper");
            let mike = json!({"session": "mike", "set": {"avatar_url": "/static/avatars/jasper.png"}});
            check(control("/__control/agent", &mike).is_ok(), "Mike has a real portrait");
            app.engine.borrow_mut().select("rachel");
            true
        })),
        ("portraits", Box::new(move |_, window, elapsed| {
            if row_portrait(window, "rachel") == 0 || row_portrait(window, "mike") == 0 || elapsed < Duration::from_millis(800) {
                return false;
            }
            measure(&o1, "paper-1x", window, ROW);
            if let Some(app) = crate::app() {
                app.engine.borrow_mut().set_reading_theme("night");
            }
            true
        })),
        ("night", Box::new(move |_, window, elapsed| {
            if elapsed < Duration::from_millis(800) {
                return false;
            }
            measure(&o2, "night-1x", window, ROW);
            crate::platform::desktop::set_ui_scale(1.5);
            true
        })),
        ("scaled", Box::new(move |_, window, elapsed| {
            if (scale(window) - 1.5).abs() > 0.01 || (row_portrait(window, "rachel") != side(ROW, 1.5) && elapsed < SETTLE) || elapsed < Duration::from_millis(800) {
                return false;
            }
            measure(&o3, "night-1.5x", window, ROW);
            change_setting(window, "avatar-size");
            true
        })),
        ("large", Box::new(move |app, window, elapsed| {
            if (row_portrait(window, "rachel") != side(LARGE_ROW, 1.5) && elapsed < SETTLE) || elapsed < Duration::from_millis(800) {
                return false;
            }
            check(app.engine.borrow().settings().get("appearance/avatarSize").and_then(|v| v.as_str().map(str::to_owned)).as_deref() == Some("large"), "the avatar size setting is kept as large");
            measure(&o4, "night-1.5x-large", window, LARGE_ROW);
            check_front_desk();
            app.engine.borrow_mut().set_reading_theme("paper");
            let mike = json!({"session": "mike", "set": {"latest_state": "thinking"}});
            check(control("/__control/agent", &mike).is_ok(), "Mike starts working");
            true
        })),
        ("no working ring", Box::new(move |app, window, elapsed| {
            let working = app.engine.borrow().roster().find("mike").is_some_and(|a| a.busy);
            if !working || elapsed < Duration::from_millis(800) {
                return false;
            }
            measure(&o5, "paper-1.5x-large-working", window, LARGE_ROW);
            if let Some((frame, mike_bounds)) = capture(&o5, "paper-1.5x-large-working-mike", window, &["Mike"], LARGE_ROW) {
                let count = accent_ring_pixels(&frame, mike_bounds, scale(window), window.global::<crate::Palette>().get_accent());
                check(count == 0, &format!("working agent Mike renders no Story ring ({count} accent pixels)"));
            } else {
                check(false, "Mike's avatar is an image in the explorer while working");
            }
            change_setting(window, "compact-explorer");
            true
        })),
        ("compact", Box::new(move |_, window, elapsed| {
            if !window.get_explorer_compact() || (row_portrait(window, "rachel") != side(LARGE_COMPACT, 1.5) && elapsed < SETTLE) || elapsed < Duration::from_millis(800) {
                return false;
            }
            measure(&o6, "paper-1.5x-large-compact", window, LARGE_COMPACT);
            true
        })),
        compact_size(out.clone(), LARGE_COMPACT, 28., "paper-1.5x-small-compact"),
        compact_size(out.clone(), 28., COMPACT, "paper-1.5x-medium-compact"),
        ("restore large size", Box::new(|_, window, _| {
            change_setting(window, "avatar-size");
            change_setting(window, "compact-explorer");
            if let Some(app) = crate::app() {
                crate::commands::run(&app, window, "list-rooms");
            }
            true
        })),
        ("pair room", Box::new(move |_, window, elapsed| {
            let room = window.get_rooms().iter().next().map_or(0, |r| r.portrait.size().width);
            if window.get_explorer_compact() || (room != side(LARGE_ROW, 1.5) && elapsed < SETTLE) || elapsed < Duration::from_millis(800) {
                return false;
            }
            check(room == side(LARGE_ROW, 1.5), &format!("a pair room's two portraits are one image at its device size: {room} px"));
            capture(&o7, "paper-1.5x-large-pair", window, &["Rachel & Mike"], LARGE_ROW);
            window.invoke_show_pairs(false);
            if let Some(app) = crate::app() {
                crate::profile_view::open(&app, window, "rachel");
            }
            true
        })),
        ("profile", Box::new(move |_, window, elapsed| {
            let info = window.global::<ProfileBridge>().get_info();
            let want = side(LARGE_CARD, scale(window));
            if window.get_overlay() != "profile" || info.portrait.size().width == 0 || (info.portrait.size().width != want && elapsed < SETTLE) || elapsed < Duration::from_millis(800) {
                return false;
            }
            check(info.portrait.size().width == want, &format!("the profile header's portrait is {want} px: {}", info.portrait.size().width));
            capture(&o8, "paper-1.5x-large-profile", window, &["Rachel"], LARGE_CARD);
            crate::platform::desktop::set_ui_scale(1.0);
            true
        })),
        ("back to 1x", Box::new(move |_, window, elapsed| {
            let want = side(LARGE_CARD, 1.0);
            let got = window.global::<ProfileBridge>().get_info().portrait.size().width;
            if (scale(window) - 1.0).abs() > 0.01 || (got != want && elapsed < SETTLE) || elapsed < Duration::from_millis(800) {
                return false;
            }
            check(got == want, &format!("back at 1x, the profile portrait is made again at {want} px: {got} px"));
            capture(&o9, "paper-1x-large-profile", window, &["Rachel"], LARGE_CARD);
            // An external display of another scale, as when one is plugged in
            // on a Mac: the window keeps its pixels until the window system
            // resizes it. Before `desktop::rescale` the content kept its
            // logical size, outgrew the renderer's buffer and panicked.
            frames.set(crate::headless::frames_drawn());
            crate::platform::desktop::monitor_scale_changed(2.3);
            true
        })),
        ("another monitor", Box::new(move |_, window, elapsed| {
            if (scale(window) - 2.3).abs() > 0.01 || crate::headless::frames_drawn() <= frames_seen.get() || elapsed < Duration::from_millis(400) {
                return elapsed > Duration::from_secs(5) && {
                    check(false, &format!("a 2.3x monitor draws: scale {}, {} frames since", scale(window), crate::headless::frames_drawn() - frames_seen.get()));
                    true
                };
            }
            check(true, "a 2.3x monitor draws the window in the pixels it has");
            frames2.set(crate::headless::frames_drawn());
            crate::platform::desktop::monitor_scale_changed(1.0);
            true
        })),
        ("monitor back", Box::new(move |_, window, elapsed| {
            if (scale(window) - 1.0).abs() > 0.01 || crate::headless::frames_drawn() <= frames2_at.get() || elapsed < Duration::from_millis(400) {
                return elapsed > Duration::from_secs(5) && {
                    check(false, &format!("back on a 1x monitor it draws: scale {}", scale(window)));
                    true
                };
            }
            check(true, "back on a 1x monitor it draws at 1x");
            true
        })),
    ];
    story_stages(&out, &mut stages);
    group::stages(&out, &mut stages);
    run_stages(stages);
}
