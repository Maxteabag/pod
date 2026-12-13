//! Two hidden workspaces, one shared chat split twice, closing opposite sides.
use super::{
    Rect, Stage, check, headless,
    row_overlap_checks::{id_of, rect, visit},
    run_stages, shot,
};
use i_slint_core::{
    item_tree::{ItemRc, ParentItemTraversalMode},
    items::{BasicBorderRectangle, BorderRectangle},
    window::WindowInner,
};
use slint::{ComponentHandle, Model, platform::Key};
use std::time::Duration;

/// Walk actual visible items without deduplicating ids. A stale copy of a
/// surviving pane can have exactly the same id as the expanded one.
fn drawn(window: &crate::AppWindow, prefix: &str) -> Vec<ItemRc> {
    let mut items = Vec::new();
    let root = ItemRc::new_root(WindowInner::from_pub(window.window()).component());
    visit(&root, &mut |item| {
        if !item.is_visible() {
            return true;
        }
        if id_of(item).is_some_and(|id| id.starts_with(prefix)) {
            items.push(item.clone());
            return true;
        }
        false
    });
    items.sort_by(|a, b| rect(a).0.total_cmp(&rect(b).0));
    items
}

// Selectable message text can hold the keyboard itself. Inspect the
// focus chain rather than only the transcript and editor focus flags.
pub(super) fn keyboard_region(window: &crate::AppWindow) -> Option<String> {
    let inner = WindowInner::from_pub(window.window());
    let mut item = inner.focus_item.borrow().upgrade()?;
    loop {
        if !item.is_visible() {
            return None;
        }
        if let Some(id) = id_of(&item)
            && (id.starts_with("chat:") || id.starts_with("composer-box:"))
        {
            return Some(id);
        }
        item = item.parent_item(ParentItemTraversalMode::StopAtPopups)?;
    }
}

fn border(chat: &ItemRc) -> f32 {
    let mut parent = chat.parent_item(ParentItemTraversalMode::StopAtPopups);
    while let Some(item) = parent {
        if let Some(frame) = item.downcast::<BasicBorderRectangle>() {
            return frame.as_pin_ref().border_width().get();
        }
        if let Some(frame) = item.downcast::<BorderRectangle>() {
            return frame.as_pin_ref().border_width().get();
        }
        parent = item.parent_item(ParentItemTraversalMode::StopAtPopups);
    }
    -1.
}

fn click((x, y, w, h): Rect) {
    headless::click(x + w / 2., y + h / 2.);
}

fn split(active: usize, action: &'static str) -> Stage {
    (
        action,
        Box::new(move |app, window, elapsed| {
            let chats = drawn(window, "chat:");
            if chats.len() != 2 || elapsed < Duration::from_millis(300) {
                return false;
            }
            let model = window.get_panes();
            let focused = keyboard_region(window);
            let widths = [border(&chats[0]), border(&chats[1])];
            let id = app.active_id();
            check(
                model
                    .iter()
                    .map(|p| p.id.to_string())
                    .eq(app.pane_drafts().into_iter().map(|p| p.0))
                    && model.row_count() == 4
                    && model.iter().filter(|p| p.shown).count() == 2
                    && model
                        .iter()
                        .filter(|p| p.active)
                        .map(|p| p.id)
                        .eq([id.clone()]),
                "four aligned model rows with two shown and one active",
            );
            check(
                id_of(&chats[active]) == Some(format!("chat:{id}"))
                    && widths[active] > widths[1 - active]
                    && widths[1 - active] > 0.
                    && (focused == Some(format!("chat:{id}"))
                        || focused == Some(format!("composer-box:{id}"))),
                &format!(
                    "before {action}: focus and border on side {active}, widths {widths:?}, {focused:?}"
                ),
            );
            let (x, y, w, h) = rect(&chats[1 - active]);
            match action {
                "message" => {
                    let row = drawn(window, "row:")
                        .iter()
                        .map(rect)
                        .find(|r| super::within(r, &(x, y, w, h)));
                    let Some(row) = row else { return false };
                    click(row);
                }
                "composer" => click(rect(&drawn(window, "composer-editor")[1 - active])),
                "header" => headless::click(x + w * 0.55, y - 5.),
                "empty margin" => headless::click(x + 3., y + h / 2.),
                "left" => headless::press_with(&[Key::Control, Key::Alt], Key::LeftArrow),
                "right" => headless::press_with(&[Key::Control, Key::Alt], Key::RightArrow),
                "close" => headless::press_with(&[Key::Control, Key::Alt], "x"),
                _ => unreachable!(),
            }
            true
        }),
    )
}

pub(super) fn run(out: String) {
    let mut stages: Vec<Stage> = vec![(
        "open third workspace",
        Box::new(|app, window, _| {
            if !app.active_report().composer_focused {
                return false;
            }
            window.invoke_create_workspace();
            window.invoke_create_workspace();
            window.invoke_chat_chosen("rachel".into());
            true
        }),
    )];
    for close in [1, 0] {
        stages.push((
            "split right",
            Box::new(|app, window, _| {
                if window.get_workspaces().row_count() != 3
                    || !app.active_report().composer_focused
                    || app.active_session() != "rachel"
                    || drawn(window, "row:").is_empty()
                {
                    return false;
                }
                headless::pace(headless::Pacing {
                    partial: true,
                    hz: 0,
                });
                headless::verify_paint(true, None);
                headless::press_with(&[Key::Control, Key::Alt], "v");
                true
            }),
        ));
        stages.extend([
            split(1, "message"),
            split(0, "composer"),
            split(1, "header"),
            split(0, "empty margin"),
            split(1, "left"),
        ]);
        if close == 1 {
            stages.push(split(0, "right"));
        }
        stages.push(split(close, "close"));
        let out = out.clone();
        stages.push((
            "expanded survivor",
            Box::new(move |app, window, elapsed| {
                if elapsed < Duration::from_millis(500) {
                    return false;
                }
                let panes = window.get_panes();
                let id = app.active_id();
                let chats = drawn(window, "chat:");
                let editors = drawn(window, "composer-box:");
                check(
                    panes.row_count() == 3
                        && panes.iter().filter(|p| p.shown).count() == 1
                        && panes.iter().any(|p| {
                            p.shown && p.active && p.id == id && p.x == 0. && p.width == 1.
                        })
                        && chats.len() == 1
                        && id_of(&chats[0]) == Some(format!("chat:{id}"))
                        && border(&chats[0]) == 0.
                        && editors.len() == 1
                        && id_of(&editors[0]) == Some(format!("composer-box:{id}")),
                    &format!(
                        "closed side {close}: one full pane, {} chats, {} composers",
                        chats.len(),
                        editors.len()
                    ),
                );
                let paint = headless::paint();
                check(
                    paint.compared > 0 && paint.stale.is_empty(),
                    &format!("partial vs full repaint {paint:?}"),
                );
                headless::verify_paint(false, None);
                shot(&out, &format!("closed-{close}"));
                true
            }),
        ));
    }
    run_stages(stages);
}
