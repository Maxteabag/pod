//! The preview remains the last message. Read state has a separate
//! visual marker and a localized announcement on the mounted result.
use super::*;

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str, unread: bool) {
    let folder = out.to_owned();
    stages.push((
        "open the agent switcher",
        Box::new(|_, w, _| {
            if w.get_switcher_open() {
                return false;
            }
            headless::press_with(&[Key::Control], "k");
            true
        }),
    ));
    stages.push((
        "search the live switcher",
        Box::new(|_, w, elapsed| {
            if !w.get_switcher_open() || elapsed < Duration::from_millis(200) {
                return false;
            }
            headless::type_text("mike");
            true
        }),
    ));
    stages.push((
        "inspect Mike's switcher announcement",
        Box::new(move |app, w, elapsed| {
            if w.get_switcher_query() != "mike" || elapsed < Duration::from_millis(300) {
                return false;
            }
            let Some((index, row)) = w
                .get_switcher_rows()
                .iter()
                .enumerate()
                .find(|(_, r)| r.kind == "agent" && r.label == "Mike")
            else {
                return false;
            };
            let id = format!("switcher-agent:{index}");
            let result = crate::e2e::native_ui_checks::element(&id);
            let preview = app
                .engine
                .borrow()
                .roster()
                .present_session("mike")
                .unwrap()
                .preview();
            let expected = if unread { "未读消息" } else { "" };
            check(
                result.is_some_and(|item| {
                    item.accessible_role() == Some(AccessibleRole::ListItem)
                        && item.accessible_label().as_deref() == Some("Mike")
                        && item.accessible_description().unwrap_or_default() == expected
                        && !preview.is_empty()
                        && row.detail == crate::view::one_line(&preview)
                        && item.accessible_value().unwrap_or_default() == row.detail
                        && (row.group == "unread") == unread
                }),
                &format!(
                    "switcher announcement {expected:?} matches the dot and keeps preview {:?}",
                    row.detail
                ),
            );
            let name = if unread {
                "switcher-unread"
            } else {
                "switcher-snoozed"
            };
            shot(&folder, name);
            inspect_signal(w, &format!("{folder}/{name}.png"), unread);
            headless::press(Key::Escape);
            true
        }),
    ));
    stages.push((
        "close the agent switcher",
        Box::new(|_, w, _| !w.get_switcher_open()),
    ));
}

fn inspect_signal(window: &crate::AppWindow, path: &str, unread: bool) {
    use beauty_compiler::geometry::Box2;
    let signals = ElementQuery::from_root(window)
        .match_predicate(|e| e.type_name().is_some_and(|name| name == "AgentSignal"))
        .find_all();
    let [slot] = signals.as_slice() else {
        return check(
            false,
            &format!("one switcher agent signal, found {}", signals.len()),
        );
    };
    let (x, y, w, h) = rect(slot);
    let scale = window.window().scale_factor();
    let image = image::open(path).unwrap().to_rgb8();
    let accent = window.global::<crate::Palette>().get_accent();
    let px = |n: f32| (n * scale).round() as u32;
    let (mut left, mut top, mut right, mut bottom) = (image.width(), image.height(), 0, 0);
    let mut count = 0;
    for j in px(y)..px(y + h).min(image.height()) {
        for i in px(x)..px(x + w).min(image.width()) {
            let p = image.get_pixel(i, j);
            if p[0].abs_diff(accent.red()) <= 8
                && p[1].abs_diff(accent.green()) <= 8
                && p[2].abs_diff(accent.blue()) <= 8
            {
                left = left.min(i);
                top = top.min(j);
                right = right.max(i + 1);
                bottom = bottom.max(j + 1);
                count += 1;
            }
        }
    }
    if !unread || count == 0 {
        check(
            !unread && count == 0,
            "only the unread visit paints a switcher dot",
        );
        return;
    }
    let ink = Box2(
        left as f32 / scale,
        top as f32 / scale,
        (right - left) as f32 / scale,
        (bottom - top) as f32 / scale,
    );
    let lane = Box2(x, y, w, h);
    check(
        lane.status_dot(ink, count, scale),
        &format!("complete switcher dot: {count} accent pixels at {ink:?} inside {lane:?}"),
    );
}
