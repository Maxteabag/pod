//! Exercise actual menu hits over the adjacent chat and the reader reached
//! from the 88px pane. The panes deliberately show the same conversation.
use super::*;
use i_slint_core::{item_tree::ItemRc, window::WindowInner};

fn hit((x, y, w, h): Rect) {
    headless::click(x + w / 2., y + h / 2.);
}

fn bounds(id: &str) -> Option<Rect> {
    native_ui_checks::element(id).map(|e| rect(&e))
}

pub(super) fn search_fits(w: &crate::AppWindow, search: Rect) {
    let tree = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let fits = chrome_layout_checks::descendant(&tree, "chat-menu-search").and_then(|row| {
        let width = |s| gallery::options::text_size(&row, s).map(|v| v.0);
        Some(width("Search in chat")? + width("Ctrl+F")? + 28.)
    });
    check(
        within(&search, &rect(&element("workspace-canvas")))
            && fits.is_some_and(|needed| needed <= search.2),
        &format!("Search and shortcut require {fits:?} in {search:?}"),
    );
}

fn checkmark(w: &crate::AppWindow) {
    use i_slint_core::items::{ClippedImage, ImageItem};
    let tree = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let selected = w
        .global::<crate::ChatMenu>()
        .get_activity_choices()
        .iter()
        .find(|option| option.current);
    let mark = selected.and_then(|option| {
        let id = format!("chat-menu-activity:{}", option.value);
        let row = chrome_layout_checks::descendant(&tree, &id)?;
        let (_, y, _, height) = row_overlap_checks::rect(&row);
        let mut offset = None;
        row_overlap_checks::visit(&row, &mut |item| {
            if item.is_visible()
                && (item.downcast::<ImageItem>().is_some()
                    || item.downcast::<ClippedImage>().is_some())
            {
                let (_, top, _, h) = row_overlap_checks::rect(item);
                offset = Some((top + h / 2. - y - height / 2.).abs());
            }
            offset.is_some()
        });
        offset
    });
    check(
        mark.is_some_and(|dy| dy * w.window().scale_factor() <= 1.),
        &format!("activity checkmark is centered in the chosen row: {mark:?}"),
    );
}

pub(super) fn walk(out: String) -> Stage {
    let mut step = 0;
    let mut since = Duration::ZERO;
    let mut owner = slint::SharedString::default();
    (
        "use the compact chat menu and return from Artifacts",
        Box::new(move |app, w, elapsed| {
            if elapsed - since < Duration::from_millis(380) {
                return false;
            }
            let menu = w.global::<crate::ChatMenu>();
            let canvas = rect(&element("workspace-canvas"));
            match step {
                0 => {
                    owner = app.active_id();
                    hit(rect(&element(&format!("chat-menu:{owner}"))));
                }
                1 => {
                    let Some(search) = bounds("chat-menu-search") else {
                        return false;
                    };
                    let Some(activity) = bounds("chat-menu-activity") else {
                        return false;
                    };
                    search_fits(w, search);
                    check(
                        menu.get_open() == owner && within(&activity, &canvas),
                        "the activity menu stays in the workspace",
                    );
                    let pane = rect(&element(&format!("chat:{owner}")));
                    check(
                        activity.0 + activity.2 / 2. > pane.0 + pane.2,
                        "the submenu hit crosses the narrow pane edge",
                    );
                    shot(&out, "compact-chat-menu");
                    hit(activity);
                }
                2 => {
                    let Some(back) = bounds("chat-menu-back") else {
                        return false;
                    };
                    check(
                        menu.get_submenu() == "activity"
                            && menu.get_open() == owner
                            && app.active_id() == owner
                            && back.2 >= 200.
                            && within(&back, &canvas),
                        &format!("the original pane owns a readable submenu at {back:?}"),
                    );
                    checkmark(w);
                    shot(&out, "compact-chat-activity");
                    hit(back);
                }
                3 => {
                    if bounds("chat-menu-search").is_none() {
                        return false;
                    }
                    // Dismiss over the other conversation without activating it.
                    headless::click(canvas.0 + canvas.2 - 18., canvas.1 + canvas.3 * 0.7);
                }
                4 => {
                    check(
                        menu.get_open().is_empty() && app.active_id() == owner,
                        "one click dismisses the menu without entering the chat behind it",
                    );
                    if !menu.get_open().is_empty() {
                        crate::chat_menu::close(w);
                    }
                    hit(rect(&element(&format!("pane-artifacts:{owner}"))));
                }
                5 => {
                    let bridge = w.global::<ArtifactPanelBridge>();
                    if !bridge.get_open() || bridge.get_total_count() != 2 {
                        return false;
                    }
                    let strip = bounds("artifact-panel-strip");
                    let close = bounds("block-view-close");
                    check(
                        strip.is_some_and(|r| r.2 >= 180. && within(&r, &canvas))
                            && close.is_some_and(|r| r.2 >= 24. && within(&r, &canvas))
                            && w.get_panes()
                                .iter()
                                .all(|p| !p.shown || p.width * canvas.2 >= 88.),
                        &format!(
                            "the reader fits its controls without crushing a chat: {strip:?}, {close:?}"
                        ),
                    );
                    shot(&out, "compact-chat-reader");
                    if let Some(r) = close.filter(|r| within(r, &canvas)) {
                        hit(r);
                    } else {
                        crate::artifact_panel::close(app, w);
                    }
                }
                6 => {
                    if w.global::<ArtifactPanelBridge>().get_open() {
                        return false;
                    }
                    check(
                        app.active_id() == owner
                            && view().session == "rachel"
                            && w.get_panes().iter().filter(|p| p.shown).count() == 2
                            && (view().width - 0.15).abs() < 0.001
                            && w.get_splits().row_count() == 1,
                        "closing the reader restores the original 15% split",
                    );
                    shot(&out, "compact-chat-return");
                    hit(rect(&element(&format!("pane-artifacts:{owner}"))));
                }
                7 => {
                    if !w.global::<ArtifactPanelBridge>().get_open() {
                        return false;
                    }
                    headless::press_with(&[Key::Control, Key::Alt], Key::LeftArrow);
                }
                8 => {
                    if app.active_id() != owner {
                        return false;
                    }
                    crate::artifact_panel::close(app, w);
                }
                _ => {
                    check(
                        app.active_id() == owner
                            && w.get_panes().iter().filter(|p| p.shown).count() == 2
                            && w.get_splits().row_count() == 1
                            && (view().width - 0.15).abs() < 0.001,
                        "leaving the reader and closing it restores the split",
                    );
                    if !app.engine.borrow().panes().zoomed_pane_id().is_empty() {
                        app.engine.borrow_mut().with_panes(|p| p.toggle_zoom());
                        crate::pump();
                    }
                    return true;
                }
            }
            step += 1;
            since = elapsed;
            false
        }),
    )
}
