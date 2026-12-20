//! Inspect composer's menus, a real attachment thumbnail, search tabs and
//! the list of workspace destinations when the activity rail is hidden.
use super::*;
use crate::AppWindow;
use native_ui_checks::{click, element};
use slint::platform::Key;

fn inspect_corners(w: &AppWindow) {
    use beauty_compiler::geometry::Box2;
    use chrome_layout_checks::descendant;
    use i_slint_core::{
        item_tree::ItemRc,
        items::{BasicBorderRectangle, BorderRectangle},
        window::WindowInner,
    };
    let root = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let geometry = |id: &str| {
        let item = descendant(&root, id)?;
        let radius = item
            .downcast::<BasicBorderRectangle>()
            .map(|r| r.as_pin_ref().border_radius())
            .or_else(|| {
                item.downcast::<BorderRectangle>()
                    .map(|r| r.as_pin_ref().border_radius())
            })?;
        let (x, y, width, height) = row_overlap_checks::rect(&item);
        Some((Box2(x, y, width, height), radius.get()))
    };
    let pair = geometry("workspace-popover").zip(geometry("workspace-menu-show-rail"));
    check(
        pair.is_some_and(|((frame, outer), (button, inner))| {
            frame.bottom_row_fits(button, outer, inner, w.window().scale_factor())
        }),
        &format!("last menu row shares its frame's inset corners {pair:?}"),
    );
}

fn frame(
    out: &str,
    name: &'static str,
    ready: fn(&AppWindow) -> bool,
    next: fn(&AppWindow),
) -> Stage {
    let out = out.to_owned();
    let mut since = None;
    (
        name,
        Box::new(move |_, w, elapsed| {
            if !ready(w) {
                since = None;
                return false;
            }
            if elapsed - *since.get_or_insert(elapsed) < Duration::from_millis(320) {
                return false;
            }
            shot(&out, name);
            next(w);
            true
        }),
    )
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push((
        "open Rachel's sidebar menu",
        Box::new(|_, w, _| {
            use slint::platform::{PointerEventButton, WindowEvent};
            let Some(row) = element("sidebar-row:rachel") else {
                return false;
            };
            let (x, y, width, height) = rect(&row);
            let position = slint::LogicalPosition::new(x + width / 2., y + height / 2.);
            headless::pointer_move(position.x, position.y);
            let button = PointerEventButton::Right;
            w.window()
                .dispatch_event(WindowEvent::PointerPressed { position, button });
            w.window()
                .dispatch_event(WindowEvent::PointerReleased { position, button });
            true
        }),
    ));
    stages.push(frame(
        out,
        "menu-snooze",
        |_| element("row-menu").is_some(),
        |w| {
            let menu = rect(&element("row-menu").unwrap());
            for item in w.global::<crate::RowMenu>().get_choices().iter() {
                let target = element(&format!("row-menu:{}", item.value)).map(|e| rect(&e));
                check(
                    target.is_some_and(|r| r.2 > 0. && r.3 >= 24. && within(&r, &menu)),
                    &format!("snooze {} {target:?} within {menu:?}", item.label),
                );
            }
            headless::press(Key::Escape);
        },
    ));
    stages.push((
        "open context menu",
        Box::new(|_, _, _| {
            element("row-menu").is_none() && report().composer_focused && click("composer-attach")
        }),
    ));
    stages.push(frame(
        out,
        "menu-context",
        |_| element("plus-attach-file").is_some(),
        |w| {
            use i_slint_core::{item_tree::ItemRc, window::WindowInner};
            let inner = WindowInner::from_pub(w.window());
            let row = inner.active_popups().iter().find_map(|popup| {
                let tree = ItemRc::new_root(popup.component.clone());
                chrome_layout_checks::descendant(&tree, "plus-attach-file")
            });
            let label = row.as_ref().and_then(|r| errorbar::label_bounds(r, "Attach file"));
            let key = row.as_ref()
                .and_then(|r| chrome_layout_checks::descendant(r, "attach-file-shortcut"))
                .and_then(|keycap| errorbar::label_bounds(&keycap, "Ctrl+Shift+O"));
            check(
                label.zip(key).is_some_and(|(l,k)| l.0 + l.2 < k.0),
                &format!("Attach file {label:?} and its full shortcut {key:?} fit side by side"),
            );
            headless::click(1020., 182.);
        },
    ));
    stages.push((
        "open chat menu",
        Box::new(|app, _, elapsed| {
            elapsed >= Duration::from_millis(200)
                && element("plus-attach-file").is_none()
                && click(&format!("chat-menu:{}", app.active_id()))
        }),
    ));
    stages.push(frame(
        out,
        "menu-chat",
        |w| !w.global::<crate::ChatMenu>().get_open().is_empty(),
        |w| {
            headless::press(Key::Escape);
            crate::look::set_pref(&app_now(), w, "navrail", "off");
        },
    ));
    stages.push((
        "open workspace destinations",
        Box::new(|_, w, elapsed| {
            elapsed >= Duration::from_millis(250)
                && w.global::<crate::ChatMenu>().get_open().is_empty()
                && click("sidebar-more-menu")
        }),
    ));
    stages.push(frame(
        out,
        "menu-workspace",
        |_| element("workspace-popover").is_some(),
        |w| {
            inspect_corners(w);
            headless::press(Key::Escape);
            app_now().focus_composer();
        },
    ));
    stages.push((
        "reopen workspace before a global shortcut",
        Box::new(|_, _, elapsed| {
            if elapsed < Duration::from_millis(250) {
                return false;
            }
            check(
                element("workspace-popover").is_none(),
                "Escape closed Workspace",
            );
            if element("workspace-popover").is_none() {
                check(click("sidebar-more-menu"), "reopen Workspace");
            }
            true
        }),
    ));
    stages.push((
        "open foreground palette",
        Box::new(|_, _, elapsed| {
            if elapsed < Duration::from_millis(300) || element("workspace-popover").is_none() {
                return false;
            }
            headless::press_with(&[Key::Control], "k");
            true
        }),
    ));
    stages.push((
        "the palette replaces workspace",
        Box::new(|_, w, elapsed| {
            if elapsed < Duration::from_millis(300) || !w.get_switcher_open() {
                return false;
            }
            check(
                element("workspace-popover").is_none(),
                "no stale popover behind the palette",
            );
            headless::press(Key::Escape);
            true
        }),
    ));
    stages.push((
        "one Escape closes the foreground palette",
        Box::new(|app, w, elapsed| {
            if elapsed < Duration::from_millis(250) {
                return false;
            }
            check(
                !w.get_switcher_open() && element("workspace-popover").is_none(),
                "one Escape dismissed the palette without reopening Workspace",
            );
            app.focus_composer();
            true
        }),
    ));
    stages.push((
        "load the scratch thumbnail",
        Box::new(|app, _, _| {
            if !report().composer_focused {
                return false;
            }
            app.engine.borrow_mut().set_shared_filesystem(false);
            headless::press_with(&[Key::Control, Key::Shift], "O");
            true
        }),
    ));
    stages.push(frame(
        out,
        "menu-attachment",
        |_| {
            view()
                .attachments
                .iter()
                .any(|a| a.thumbnail.size().width > 0)
        },
        |w| {
            for chip in view().attachments.iter() {
                w.invoke_remove_attachment(app_now().active_id(), chip.id);
            }
            check(
                element("workspace-popover").is_none(),
                "Escape closed the workspace menu",
            );
            run_command(w, "search-messages");
        },
    ));
    stages.push((
        "search the conversation",
        Box::new(|_, w, elapsed| {
            if !w.get_switcher_open() || elapsed < Duration::from_millis(200) {
                return false;
            }
            headless::type_text("rachel");
            true
        }),
    ));
    stages.push(frame(
        out,
        "menu-search",
        |w| w.get_switcher_tabs().row_count() > 0,
        |_| headless::press(Key::Escape),
    ));
    stages.push((
        "keyboard palette",
        Box::new(|_, w, elapsed| {
            if w.get_switcher_open() || elapsed < Duration::from_millis(250) {
                return false;
            }
            app_now().engine.borrow_mut().set_reading_theme(&preset());
            crate::pump();
            run_command(w, "switcher");
            true
        }),
    ));
    stages.push(frame(
        out,
        "menu-palette",
        |w| w.get_switcher_open(),
        |w| {
            labels::guide(w);
            headless::press(Key::Escape);
        },
    ));
    stages.push((
        "open font options",
        Box::new(|_, w, elapsed| {
            if w.get_switcher_open() || elapsed < Duration::from_millis(250) {
                return false;
            }
            run_command(w, "choose-font");
            true
        }),
    ));
    stages.push(frame(
        out,
        "menu-fonts",
        |w| w.get_overlay() == "fonts",
        |_| {},
    ));
}
