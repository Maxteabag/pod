//! The keys the Artifacts panel answers while it has the keyboard.
use super::*;

/// Handles keyboard navigation while the right-hand Artifacts panel has focus
/// (or is fullscreen). Returns `false` for scroll/link/global keys so the
/// panel's `FocusScope` or global shortcuts handle them normally.
pub fn key(app: &Rc<App>, window: &AppWindow, chord: &str) -> bool {
    let bridge = window.global::<ArtifactPanelBridge>();
    if !bridge.get_open() {
        return false;
    }
    if chord == "Escape" && bridge.get_reader_active() {
        reader::hide(&bridge);
        return true;
    }
    let action = crate::keymap::local_action("artifact-viewer", chord);
    if bridge.get_editing() {
        match action {
            Some("escape") => stop_editing(app, window),
            Some("viewer-save") => save_canvas_edit(app, window),
            _ => return false,
        }
        return true;
    }
    if transcript::key(app, window, chord) {
        return true;
    }
    if bridge.get_aux_tab() != "canvas" {
        if chord == "Escape" {
            close(app, window);
            return true;
        }
        return false;
    }
    if action == Some("viewer-find") && reader::show(&bridge) {
        return true;
    }
    if action == Some("viewer-fullscreen") {
        let fullscreen = !bridge.get_fullscreen();
        bridge.set_fullscreen(fullscreen);
        bridge.invoke_fullscreen_changed(fullscreen);
        return true;
    }
    if action == Some("viewer-wrap") && bridge.get_showing_source() {
        bridge.set_wrap(!bridge.get_wrap());
        return true;
    }
    if action == Some("viewer-copy") && !bridge.get_export_text().is_empty()
        && matches!(bridge.get_mode().as_str(), "code" | "table" | "report")
    {
        window.global::<crate::BlockBridge>().invoke_copy(bridge.get_export_text());
        return true;
    }
    if action == Some("viewer-changes") && differences::toggle(window) {
        return true;
    }
    let mode = bridge.get_mode();
    if action == Some("viewer-edit") && mode != "list" && bridge.get_editable() && !bridge.get_read_only() {
        toggle_canvas_edit(app, window);
        return true;
    }
    if history::key(app, window, action, chord) {
        return true;
    }
    if action == Some("viewer-save") {
        save_canvas_edit(app, window);
        return true;
    }
    if action == Some("share-artifact") {
        return crate::share_view::open_on_panel(app, window);
    }
    if mode == "native_ui" && crate::native_ui::canvas_key(window, chord) {
        return true;
    }
    let total = LIST_IDS.with(|l| l.borrow().len()) as i32;
    if mode == "list" {
        let cur = bridge.get_selected_index();
        match chord {
            "Up" | "K" if total > 0 => {
                bridge.set_selected_index((cur - 1).clamp(0, total - 1));
                return true;
            }
            "Down" | "J" if total > 0 => {
                let next = if cur < 0 { 0 } else { (cur + 1).clamp(0, total - 1) };
                bridge.set_selected_index(next);
                return true;
            }
            "Home" | "G" if total > 0 => {
                bridge.set_selected_index(0);
                return true;
            }
            "End" | "Shift+G" if total > 0 => {
                bridge.set_selected_index(total - 1);
                return true;
            }
            "Return" | "Right" | "Space" if total > 0 => {
                let idx = cur.clamp(0, total - 1) as usize;
                let id = LIST_IDS.with(|l| l.borrow().get(idx).cloned());
                if let Some(id) = id {
                    open_list_item(app, window, &id);
                    return true;
                }
            }
            "Escape" => {
                close(app, window);
                return true;
            }
            _ => {}
        }
        return false;
    }
    match action.unwrap_or(chord) {
        "viewer-previous" => {
            if mode == "image" && bridge.get_images().row_count() > 1 {
                bridge.invoke_image_moved(-1);
                return true;
            }
            if total > 1 {
                step_item(app, window, -1);
                return true;
            }
        }
        "viewer-next" => {
            if mode == "image" && bridge.get_images().row_count() > 1 {
                bridge.invoke_image_moved(1);
                return true;
            }
            if total > 1 {
                step_item(app, window, 1);
                return true;
            }
        }
        "viewer-list" if total > 0 => {
            let session = LIST_SESSION.with_borrow(Clone::clone);
            show_list(app, window, &session);
            return true;
        }
        "newer-version" if bridge.get_newer() => {
            bridge.invoke_show_newer();
            return true;
        }
        "B" if bridge.get_browser() => {
            bridge.invoke_open_browser();
            return true;
        }
        "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" if bridge.get_links() > 0 => {
            if let Ok(n) = chord.parse::<i32>() {
                bridge.invoke_open_link(n - 1);
                return true;
            }
        }
        "escape" => {
            if !history::leave(app, window) {
                close(app, window);
            }
            return true;
        }
        _ => {}
    }
    false
}
