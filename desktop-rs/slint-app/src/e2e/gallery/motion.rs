//! Capture the first painted theme and the settled controls separately.
//! Sampling the Slint palette alone misses an animated button's previous fill.
use super::*;
use crate::AppWindow;
use native_ui_checks::element;

fn new_chat(w: &AppWindow) -> Option<Rect> {
    let button = element("sidebar-new-chat").as_ref().map(rect);
    check(in_window(w, button), &format!("New chat target {button:?}"));
    button
}

fn sample(w: &AppWindow, area: Rect) -> Option<[u8; 3]> {
    let (x, y, width, height) = area;
    let scale = w.window().scale_factor();
    // Between the plus and the corner of the button.
    headless::frame_rgb()
        .get_pixel_checked(
            ((x + width * 0.25) * scale) as u32,
            ((y + height * 0.25) * scale) as u32,
        )
        .map(|p| p.0)
}

// Mike's photo fills the source. A point one ninth down its diagonal
// lies inside a soft corner and outside a circle. Wait for the decoder
// to supply the expected mask, then wait for the next paint.
fn current_shape(w: &AppWindow, theme: &str) -> bool {
    let Some(pixels) = w
        .get_chats()
        .iter()
        .find(|r| r.session == "mike")
        .and_then(|r| r.portrait.to_rgba8())
    else {
        return false;
    };
    let side = pixels.width() as usize;
    let round =
        clarp_core::reading_theme::grammar(theme).avatar == beauty_compiler::grammar::Avatar::Round;
    pixels
        .as_slice()
        .get((side / 9) * (side + 1))
        .is_some_and(|pixel| if round { pixel.a < 16 } else { pixel.a > 239 })
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    let partial = std::env::var_os("CLARP_MOTION_PARTIAL").is_some();
    if partial {
        headless::pace(headless::Pacing {
            partial: true,
            hz: 60,
        });
        headless::verify_paint(true, Some(out.to_owned()));
    }
    stages.push((
        "existing portrait",
        Box::new(|_, w, _| {
            w.get_chats()
                .iter()
                .any(|row| row.session == "mike" && row.portrait.size().width > 0)
        }),
    ));
    for (step, theme) in [
        ("dark", "obsidian-frost-dark"),
        ("same-polarity", "zen-dark"),
        ("paper", "nordic-paper"),
        ("opposite-polarity", "zen-dark"),
    ] {
        let out = out.to_owned();
        let mut started = None;
        let mut shaped = None;
        let first = Rc::new(Cell::new(None));
        stages.push((
            step,
            Box::new(move |app, w, elapsed| {
                let Some((since, before)) = started else {
                    headless::pointer_exit();
                    app.engine.borrow_mut().set_reading_theme(theme);
                    crate::pump();
                    started = Some((elapsed, headless::frames_drawn()));
                    let paint = first.clone();
                    let path = out.clone();
                    headless::after_draw(Some(Box::new(move || {
                        if paint.get().is_some() {
                            return;
                        }
                        let fill = crate::window().and_then(|w| {
                            check(
                                w.get_chats().iter().any(|row| row.session == "mike" && row.portrait.size().width > 0),
                                &format!("{step} keeps the existing portrait on the first frame"),
                            );
                            new_chat(&w).and_then(|area| sample(&w, area))
                        });
                        paint.set(Some(fill));
                        super::super::shot(&path, &format!("{step}-first"));
                    })));
                    return false;
                };
                if !current_shape(w, theme) {
                    shaped = None;
                    return false;
                }
                let frame = headless::frames_drawn();
                if frame == *shaped.get_or_insert(frame) || elapsed - since < Duration::from_millis(750)
                    || headless::frames_drawn() < before + 2
                {
                    return false;
                }
                headless::after_draw(None);
                verify_theme(step, theme);
                check(current_shape(w, theme), &format!("{step} settled portrait has the expected shape after {:?}", elapsed - since));
                check(
                    w.get_chats().iter().any(|row| {
                        row.session == "rachel" && row.preview.is_empty() && row.stamp.is_empty()
                    }),
                    "populated chat with no roster preview shows neither an empty-chat label nor a date",
                );
                super::super::shot(&out, &format!("{step}-settled"));
                let baseline = first.get().flatten();
                let settled = new_chat(w).and_then(|area| sample(w, area));
                check(
                    baseline.zip(settled).is_some_and(|(a, b)| {
                        a.into_iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 2)
                    }),
                    &format!("{step} first and settled New chat fill {baseline:?} -> {settled:?}"),
                );
                true
            }),
        ));
    }

    for (name, width) in [
        ("narrow", 860.),
        ("standard", 1280.),
        ("wide", 1920.),
        ("return", 860.),
    ] {
        let out = out.to_owned();
        let mut resized = None;
        let mut hovered = None;
        stages.push((
            name,
            Box::new(move |app, w, elapsed| {
                let Some(since) = resized else {
                    headless::pointer_exit();
                    w.window().set_size(slint::LogicalSize::new(width, 800.));
                    resized = Some(elapsed);
                    return false;
                };
                if elapsed - since < Duration::from_millis(500) {
                    return false;
                }
                let size = w.window().size().to_logical(w.window().scale_factor());
                if (size.width - width).abs() > 1. || (size.height - 800.).abs() > 1. {
                    return false;
                }
                let Some((when, original, original_fill, initial_frame)) = hovered else {
                    verify_theme(name, "zen-dark");
                    super::super::shot(&out, &format!("{name}-rest"));
                    let Some(area) = new_chat(w) else { return true };
                    let (x, y, width, height) = area;
                    hovered = Some((elapsed, area, sample(w, area), headless::frames_drawn()));
                    headless::pointer_move(x + width / 2., y + height / 2.);
                    return false;
                };
                // The first paint after moving the pointer may start the
                // transition, even when a slow draw used the nominal delay.
                let delay = elapsed - when;
                let frames = headless::frames_drawn() - initial_frame;
                if delay < Duration::from_millis(500) || frames < 2 {
                    return false;
                }
                let fill = sample(w, original);
                let changed = original_fill.zip(fill).is_some_and(|(a, b)| {
                    a.into_iter().zip(b).any(|(x, y)| x.abs_diff(y) > 2)
                });
                if !changed && delay < Duration::from_secs(3) {
                    return false;
                }
                check(
                    changed,
                    &format!(
                        "{name} hover changes New chat fill {original_fill:?} -> {fill:?} after {} ms and {frames} frames",
                        delay.as_millis()
                    ),
                );
                super::super::shot(&out, &format!("{name}-hover"));
                check(
                    new_chat(w) == Some(original),
                    "hover keeps the New chat target fixed",
                );
                let editor = element(&format!("composer-box:{}", app.active_id()))
                    .as_ref()
                    .map(rect);
                check(
                    in_window(w, editor),
                    &format!("{name} composer fits at {editor:?}"),
                );
                headless::pointer_exit();
                true
            }),
        ));
    }
    if partial {
        stages.push((
            "retained frames",
            Box::new(|_, _, _| {
                let paint = headless::paint();
                headless::verify_paint(false, None);
                headless::pace(headless::Pacing::default());
                check(
                    paint.compared > 0 && paint.stale.is_empty(),
                    &format!("retained frames match full repaints: {paint:?}"),
                );
                true
            }),
        ));
    }
    stages.push((
        "add empty chat",
        Box::new(|_, _, _| {
            check(
                control(
                    "/__control/add-agent",
                    &serde_json::json!({
                        "session": "empty-chat", "persona": "New contact"
                    }),
                )
                .is_ok(),
                "created a contact without messages",
            );
            true
        }),
    ));
    let folder = out.to_owned();
    let mut frame = None;
    stages.push((
        "empty and unpreviewed rows",
        Box::new(move |_, w, _| {
            let Some(empty) = w.get_chats().iter().find(|row| row.session == "empty-chat") else {
                return false;
            };
            let now = headless::frames_drawn();
            if now == *frame.get_or_insert(now) {
                return false;
            }
            check(
                empty.preview == "No messages yet" && empty.stamp.is_empty(),
                "only the genuinely empty contact gets the empty caption, without a date",
            );
            check(
                w.get_chats().iter().any(|row| {
                    row.session == "rachel" && row.preview.is_empty() && row.stamp.is_empty()
                }),
                "the populated roster row stays private after refresh",
            );
            let mid = |id| {
                element(id).map(|e| {
                    let (_, y, _, height) = rect(&e);
                    y + height / 2.
                })
            };
            let centers = mid("sidebar-name:rachel").zip(mid("sidebar-avatar:rachel"));
            check(
                centers.is_some_and(|(name, face)| (name - face).abs() <= 2.),
                &format!("a name without a preview centers beside its portrait {centers:?}"),
            );
            super::super::shot(&folder, "roster-previews");
            true
        }),
    ));
}
