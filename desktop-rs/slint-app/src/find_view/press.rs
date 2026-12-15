//! Observe window presses before child controls consume them. Do not place
//! a TouchArea over selectable text, links, or the composer.

use super::{FIND, quiet, show};
use crate::AppWindow;
use i_slint_core::{
    accessibility::AccessibleStringProperty::Id,
    item_tree::{ItemRc, ParentItemTraversalMode},
    window::WindowInner,
};
use slint::{ComponentHandle, LogicalPosition};
use std::ops::ControlFlow::{Break, Continue};

fn contains(item: &ItemRc, point: LogicalPosition) -> bool {
    let bounds = item.geometry();
    let at = item.map_to_window(bounds.origin);
    (at.x..at.x + bounds.size.width).contains(&point.x)
        && (at.y..at.y + bounds.size.height).contains(&point.y)
}

enum Hit {
    Bar,
    Mark(String),
}

// Only the visible part of a row in its own transcript counts. Two panes
// can contain the same chat, and even unrelated chats can have equal IDs.
fn hit(window: &AppWindow, point: LogicalPosition, marks: &[(String, String)]) -> Option<Hit> {
    let inner = WindowInner::from_pub(window.window());
    let overlay = window.get_overlay();
    let docked = matches!(overlay.as_str(), "report" | crate::block_view::OVERLAY)
        && crate::artifact_panel::is_open(window);
    if window.get_surface() != "chats"
        || window.get_switcher_open()
        || (!overlay.is_empty() && !docked)
        || crate::artifact_panel::is_fullscreen(window)
        || window.global::<crate::PlaybackBridge>().get_fullscreen()
        || !inner.active_popups().is_empty()
    {
        return None;
    }
    ItemRc::new_root(inner.component()).visit_descendants(|item| {
        if !item.is_accessible() {
            return Continue(());
        }
        let Some(id) = item.accessible_string_property(Id) else {
            return Continue(());
        };
        if id == "find-bar" && item.is_visible() && contains(item, point) {
            return Break(Hit::Bar);
        }
        let Some(row) = id.strip_prefix("row:") else {
            return Continue(());
        };
        if !marks.iter().any(|(_, marked)| marked == row)
            || !contains(item, point)
            || !item.is_visible()
        {
            return Continue(());
        }
        let mut parent = item.parent_item(ParentItemTraversalMode::StopAtPopups);
        while let Some(ancestor) = parent {
            if ancestor.borrow().as_ref().clips_children() && !contains(&ancestor, point) {
                return Continue(());
            }
            if let Some(id) = ancestor.accessible_string_property(Id)
                && let Some(pane) = id.strip_prefix("chat:")
                && marks.iter().any(|(p, r)| p == pane && r == row)
            {
                return Break(Hit::Mark(pane.to_owned()));
            }
            parent = ancestor.parent_item(ParentItemTraversalMode::StopAtPopups);
        }
        Continue(())
    })
}

pub(crate) fn pressed(window: &AppWindow, point: LogicalPosition) {
    let Some(app) = crate::app() else { return };
    let marks = app.marked_rows();
    let find = FIND.with_borrow(|f| f.as_ref().filter(|f| !f.quiet).map(|f| f.pane.clone()));
    let target = if marks.is_empty() && find.is_none() {
        None
    } else {
        hit(window, point, &marks)
    };
    let keep = match &target {
        Some(Hit::Bar) => find.as_deref(),
        Some(Hit::Mark(pane)) => Some(pane.as_str()),
        None => None,
    };
    for (pane, _) in marks {
        if keep != Some(&pane) {
            app.clear_marked(&pane, None);
        }
    }
    if target.is_none() {
        crate::search_view::cancel_reveal(None);
    }
    if find.is_some() && keep != find.as_deref() {
        quiet(&app, true);
        show(&app, window);
    }
}
