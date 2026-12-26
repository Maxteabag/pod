//! Render each category and page through expanded settings without changing their values.
use super::*;
use crate::{AppWindow, settings_view};
use i_slint_core::{item_tree::ItemRc, items::Flickable, window::WindowInner};
use row_overlap_checks::{id_of, rect as bounds, visit};
use slint::platform::Key;
use std::collections::BTreeSet;

/// "SCOPE:CATEGORY[:SETTING]" (`CLARP_SHOT_COMMAND=settings-at:…`): one
/// Settings page, at a row.
pub(in crate::e2e) fn open_at(app: &crate::App, w: &AppWindow, at: &str) {
    let mut parts = at.splitn(3, ':');
    let (scope, category) = (parts.next().unwrap_or("client"), parts.next().unwrap_or("all"));
    settings_view::open(app, w);
    settings_view::scope_chosen(app, w, scope);
    settings_view::category_chosen(app, w, category);
    if let Some(id) = parts.next() {
        let at = w.get_setting_rows().iter().position(|row| row.id == id);
        check(at.is_some(), &format!("{id} listed before the shot"));
        w.set_setting_current(at.map_or(-1, |i| i as i32));
    }
}

fn inspect_page(w: &AppWindow, seen: &mut BTreeSet<String>) -> Option<(f32, f32)> {
    let root = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let list = chrome_layout_checks::descendant(&root, "settings-list")?;
    let viewport = bounds(&list);
    let mut range = None;
    visit(&list, &mut |node| {
        if !node.is_visible() {
            return true;
        }
        if range.is_none()
            && let Some(view) = node.downcast::<Flickable>()
        {
            let view = view.as_pin_ref();
            range = Some((
                -view.content_y().get(),
                (view.content_height().get() - bounds(node).3).max(0.),
            ));
        }
        let area = bounds(node);
        if area.2 > 0.
            && area.3 > 0.
            && within(&area, &viewport)
            && let Some(id) = id_of(node)
        {
            if let Some(setting) = id.strip_prefix("setting-label:") {
                seen.insert(setting.to_owned());
            } else if matches!(
                id.as_str(),
                "desktop-software-update" | "host-software-update"
            ) {
                seen.insert(id);
            }
        }
        false
    });
    range
}

fn pages(out: &str, scope: &'static str, category: &'static str) -> Stage {
    let mut seen = BTreeSet::new();
    let mut page = 0;
    let mut previous = None;
    let out = out.to_owned();
    let mut settled = Duration::ZERO;
    (
        "inspect settings page",
        Box::new(move |_, w, elapsed| {
            if elapsed < settled + Duration::from_millis(380)
                || w.get_settings_scope() != scope
                || w.get_settings_category() != category
                || !w.get_settings_focused()
            {
                return false;
            }
            let Some((offset, limit)) = inspect_page(w, &mut seen) else {
                return false;
            };
            if previous.is_some_and(|start: f32| offset <= start + 0.5) && limit - offset > 1. {
                return false;
            }
            shot(&out, &format!("settings-{scope}-{category}-{page:02}"));
            if limit - offset > 1. {
                page += 1;
                previous = Some(offset);
                settled = elapsed;
                headless::press(Key::PageDown);
                return false;
            }
            let missing = w
                .get_setting_rows()
                .iter()
                .filter(|r| {
                    r.kind != "section" && !r.id.is_empty() && !seen.contains(r.id.as_str())
                })
                .map(|r| r.id.to_string())
                .collect::<Vec<_>>();
            check(
                !seen.is_empty() && missing.is_empty(),
                &format!(
                    "{scope} {category}: {} visible labels, missing {missing:?}",
                    seen.len()
                ),
            );
            true
        }),
    )
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push((
        "open settings",
        Box::new(|app, w, _| {
            settings_view::open(app, w);
            true
        }),
    ));
    for (scope, category) in [
        ("client", "chats"),
        ("client", "appearance"),
        ("client", "reading"),
        ("client", "audio"),
        ("client", "keyboard"),
        ("client", "client"),
        ("host", "processes"),
        ("host", "chats"),
        ("host", "speech"),
        ("host", "status"),
    ] {
        stages.push((
            "select settings category",
            Box::new(move |app, w, _| {
                if w.get_surface() != "settings" || app.engine.borrow().host_status_loading() {
                    return false;
                }
                if w.get_settings_scope() != scope {
                    w.invoke_settings_scope_chosen(scope.into());
                }
                w.invoke_settings_category_chosen(category.into());
                for row in w
                    .get_setting_rows()
                    .iter()
                    .filter(|r| r.kind == "disclosure" && !r.on)
                {
                    settings_view::toggle_disclosure(&row.id);
                }
                settings_view::show(app, w);
                w.invoke_focus_settings();
                headless::press(Key::Home);
                true
            }),
        ));
        stages.push(pages(out, scope, category));
    }
}
