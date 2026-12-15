//! Exercise the actual find field inside the left chat's clip.
use super::*;
use crate::FindBridge;
use slint::platform::Key;

fn bounds(id: &str) -> Option<Rect> {
    native_ui_checks::element(id).as_ref().map(rect)
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push((
        "split beside Rachel",
        Box::new(|app, _, _| {
            let left = app.active_id();
            app.engine.borrow_mut().with_panes(|p| {
                p.split_active("vertical", "mike");
                p.focus_pane(&left);
            });
            crate::pump();
            true
        }),
    ));

    for (share, name) in [(0.30, "findbar-01-compact"), (0.15, "findbar-02-narrow")] {
        let out = out.to_owned();
        stages.push((
            "resize left chat",
            Box::new(move |app, window, _| {
                let Some(split) = window.get_splits().row_data(0) else {
                    return false;
                };
                check(split.vertical, "vertical split");
                window.invoke_resize_split(split.id, share);
                app.focus_composer();
                true
            }),
        ));
        stages.push((
            "find in Rachel",
            Box::new(move |app, _, elapsed| {
                if elapsed < Duration::from_millis(300) {
                    return false;
                }
                check(
                    app.active_view().is_some_and(|p| {
                        p.session == "rachel" && p.x == 0. && (p.width - share).abs() < 0.001
                    }),
                    name,
                );
                headless::press_with(&[Key::Control], "f");
                true
            }),
        ));
        stages.push((
            "type a prefix of Hello and help",
            Box::new(|_, window, elapsed| {
                if elapsed < Duration::from_millis(300) {
                    return false;
                }
                check(
                    window.global::<FindBridge>().get_open(),
                    "Ctrl+F opened find",
                );
                headless::type_text("hel");
                true
            }),
        ));
        stages.push((
            name,
            Box::new(move |app, window, elapsed| {
                if elapsed < Duration::from_millis(550) {
                    return false;
                }
                let find = window.global::<FindBridge>();
                check(
                    find.get_text() == "hel" && find.get_total() == 2,
                    "both matches found",
                );
                let chat = bounds(&format!("chat:{}", app.active_id()));
                let bar = bounds("find-bar");
                check(
                    bar.zip(chat).is_some_and(|(b, c)| within(&b, &c)),
                    &format!("{name} bar {bar:?} inside chat {chat:?}"),
                );
                for id in [
                    "find-field",
                    "find-count",
                    "find-older",
                    "find-newer",
                    "find-close",
                ] {
                    let item = bounds(id);
                    check(
                        item.zip(bar).zip(chat).is_some_and(|((r, b), c)| {
                            within(&r, &b)
                                && within(&r, &c)
                                && (id != "find-field" || r.2 >= 3. * r.3)
                        }),
                        &format!("{name} {id} {item:?} fits"),
                    );
                }
                let matched = bounds(&format!("row:{}", app.marked_row()));
                check(
                    matched
                        .zip(bar)
                        .is_some_and(|(hit, control)| hit.1 >= control.1 + control.3 - 0.5),
                    &format!("highlight {matched:?} clears the find bar {bar:?}"),
                );
                // A ring placed on a flush reply cuts into its initial
                // and footer. Require the solid mark in the outer gutter.
                if let Some((x, y, width, h)) = matched
                    && (window.global::<crate::Design>().get_log() || width < 150.)
                {
                    let ink = window.global::<crate::Palette>().get_accent();
                    let scale = window.window().scale_factor();
                    let img = headless::frame_rgb();
                    let count = |column: f32| {
                        let col = (column * scale).floor() as u32;
                        ((y * scale).ceil() as u32..((y + h) * scale) as u32)
                            .filter(|&row| {
                                img.get_pixel_checked(col, row)
                                    .is_some_and(|p| p.0 == [ink.red(), ink.green(), ink.blue()])
                            })
                            .count()
                    };
                    let outside = count(x - 3.);
                    let inside = count(x + 1.);
                    check(
                        outside >= 8 && inside < outside / 2,
                        &format!(
                            "Search marks the gutter at x={x} outside={outside} inside={inside}"
                        ),
                    );
                }
                shot(&out, name);
                check(native_ui_checks::click("find-older"), "click older");
                true
            }),
        ));
        stages.push((
            "navigate and close",
            Box::new(|_, window, elapsed| {
                if elapsed < Duration::from_millis(300) {
                    return false;
                }
                check(
                    window.global::<FindBridge>().get_number() == 1,
                    "older match shown",
                );
                check(native_ui_checks::click("find-close"), "click close");
                true
            }),
        ));
        stages.push((
            "find dismissed",
            Box::new(|_, window, _| {
                check(!window.global::<FindBridge>().get_open(), "search closed");
                true
            }),
        ));
    }
}
