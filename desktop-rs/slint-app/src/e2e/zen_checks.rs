//! Drive Zen reading mode through the window's real keyboard events.
use super::*;
use i_slint_backend_testing::ElementQuery;
use slint::platform::Key;

fn toggle() {
    headless::press_with(&[Key::Control, Key::Shift], Key::F11);
}

fn ctrl(key: &str) {
    headless::press_with(&[Key::Control], key);
}

fn transcript() -> Rect {
    let id = format!("chat:{}", app_now().active_id());
    ElementQuery::from_root(&crate::window().unwrap())
        .match_predicate(move |element| element.accessible_id().as_deref() == Some(id.as_str()))
        .find_first()
        .map_or((0., 0., 0., 0.), |element| rect(&element))
}

fn chrome() -> [bool; 6] {
    let pane = app_now().active_id();
    [
        spoken_drawn("sidebar-new-chat"),
        spoken_drawn("rail-sidebar-toggle"),
        spoken_drawn(&format!("pane-name:{pane}")),
        spoken_drawn(&format!("composer-box:{pane}")),
        spoken_drawn("shortcut-footer"),
        spoken_drawn("active-workspace-tab"),
    ]
}

fn full_canvas(window: &crate::AppWindow) {
    let (x, y, width, height) = transcript();
    check(
        chrome() == [false; 6],
        &format!(
            "no sidebar, rail, header, composer, footer or tabs: {:?}",
            chrome()
        ),
    );
    check(
        y.abs() <= 1.
            && (height - 800.).abs() <= 1.
            && (width + 2. * x - 1280.).abs() <= 1.
            && window.get_zen_active(),
        &format!("transcript fills the 1280 × 800 canvas: {:?}", transcript()),
    );
}

pub(super) fn zen_reading(out: String) {
    let before = Rc::new(Cell::new(((0., 0., 0., 0.), [false; 6])));
    let baseline = before.clone();
    let open_escape = before.clone();
    let closed = before.clone();
    let closed_baseline = before.clone();
    let closed_shortcut = before.clone();
    let normal_shot = out.clone();
    let scroll = Rc::new(Cell::new(0.));
    let page_up_offset = scroll.clone();
    let wheel_offset = scroll.clone();
    let arrow_offset = scroll.clone();
    let alternate_offset = scroll.clone();
    let closed_baseline_scroll = scroll.clone();
    let end_scroll = scroll.clone();
    let page_start_row = Rc::new(Cell::new(0));
    let page_end_row = page_start_row.clone();
    run_stages(vec![
        (
            "prepare a chat",
            Box::new(|app, window, _| {
                if view().session != "rachel" || !report().composer_focused {
                    return false;
                }
                crate::look::set_pref(&app_now(), window, "chatheader", "on");
                crate::look::set_pref(&app_now(), window, "shortcutbar", "on");
                crate::look::set_pref(&app_now(), window, "navrail", "on");
                window.set_sidebar_visible(true);
                check(
                    control(
                        "/__control/rich",
                        &serde_json::json!({"session": "rachel", "count": 48}),
                    )
                    .is_ok(),
                    "seed a long transcript",
                );
                // Mount a tab strip without moving the fixture away from its seeded chat.
                let home = app.engine.borrow().panes().active_workspace().to_owned();
                window.invoke_create_workspace();
                window.invoke_switch_workspace(home.into());
                app.focus_composer();
                true
            }),
        ),
        (
            "type a draft in Standard mode",
            Box::new(move |_, _, elapsed| {
                if view().messages.row_count() < 40
                    || !report().composer_focused
                    || elapsed < Duration::from_millis(500)
                {
                    return false;
                }
                headless::type_text("A draft to keep");
                true
            }),
        ),
        (
            "enter from Standard composer",
            Box::new(move |app, window, elapsed| {
                if app.active_draft() != "A draft to keep" || elapsed < Duration::from_millis(150) {
                    return false;
                }
                check(
                    chrome() == [true; 6],
                    &format!("all chrome starts visible: {:?}", chrome()),
                );
                let header = native_ui_checks::element(&format!("pane-name:{}", app.active_id()));
                check(
                    header.as_ref().map(rect).is_some_and(|r| r.1 + r.3 <= transcript().1 + 1.),
                    "the chat header is above the transcript",
                );
                before.set((transcript(), chrome()));
                shot(&normal_shot, "normal-chat");
                toggle();
                check(
                    window.get_zen_reading(),
                    "the chord works while typing in Standard mode",
                );
                true
            }),
        ),
        (
            "full canvas in Standard mode",
            Box::new(move |_, window, elapsed| {
                if !report().transcript_focused || elapsed < Duration::from_millis(500) {
                    return false;
                }
                full_canvas(window);
                shot(&out, "zen-reading-mode");
                headless::press(Key::End);
                headless::press(Key::PageUp);
                true
            }),
        ),
        (
            "Page Up and wheel",
            Box::new(move |_, _, elapsed| {
                if elapsed < Duration::from_millis(300) {
                    return false;
                }
                check(
                    !report().at_end && !report().follows,
                    "Page Up scrolls away from the latest message",
                );
                page_up_offset.set(report().offset);
                headless::wheel(640., 400., 180.);
                true
            }),
        ),
        (
            "wheel moved the transcript",
            Box::new(move |_, _, elapsed| {
                if elapsed < Duration::from_millis(300) {
                    return false;
                }
                check(
                    report().offset > wheel_offset.get() + 1.,
                    "wheel scrolls up",
                );
                arrow_offset.set(report().offset);
                headless::press(Key::DownArrow);
                true
            }),
        ),
        (
            "Down arrow and Page Down",
            Box::new(move |_, _, elapsed| {
                if elapsed < Duration::from_millis(300) {
                    return false;
                }
                check(
                    report().offset < scroll.get() - 1.,
                    "Down arrow scrolls towards the latest message",
                );
                scroll.set(report().offset);
                page_start_row.set(report().top);
                headless::press(Key::PageDown);
                true
            }),
        ),
        (
            "Page Down and Up arrow",
            Box::new({
                let scroll = end_scroll.clone();
                move |_, _, elapsed| {
                    if elapsed < Duration::from_millis(300) {
                        return false;
                    }
                    check(
                        report().offset < scroll.get() - 1.
                            || report().top > page_end_row.get()
                            || report().at_end,
                        &format!(
                            "Page Down advances from row {} at {:.1}px: {:?}",
                            page_end_row.get(),
                            scroll.get(),
                            report()
                        ),
                    );
                    scroll.set(report().offset);
                    headless::press(Key::UpArrow);
                    true
                }
            }),
        ),
        (
            "open Find after Up arrow",
            Box::new({
                let scroll = end_scroll.clone();
                move |_, _, elapsed| {
                    if elapsed < Duration::from_millis(300) {
                        return false;
                    }
                    check(report().offset > scroll.get() + 1., "Up arrow scrolls back");
                    ctrl("f");
                    true
                }
            }),
        ),
        (
            "search from Find",
            Box::new(|_, window, _| {
                if !crate::find_view::focused(window) {
                    return false;
                }
                headless::type_text("Question");
                headless::press(Key::Return);
                true
            }),
        ),
        (
            "Find owns Escape",
            Box::new(|_, window, _| {
                if window.global::<crate::FindBridge>().get_total() == 0 {
                    return false;
                }
                check(
                    crate::find_view::shown().is_some(),
                    "Ctrl+F finds matches in the transcript",
                );
                headless::press(Key::Escape);
                check(
                    crate::find_view::shown().is_none() && window.get_zen_active(),
                    "Escape closes Find and stays in Zen",
                );
                headless::press("v");
                true
            }),
        ),
        (
            "select and copy chat text",
            Box::new(|_, window, elapsed| {
                if window.get_overlay() != "select-text" || elapsed < Duration::from_millis(150) {
                    return false;
                }
                ctrl("a");
                ctrl("c");
                check(
                    crate::platform::clipboard::text()
                        .is_some_and(|text| text.contains("Question")),
                    "text selected from the transcript copies with Ctrl+C",
                );
                headless::press(Key::Escape);
                check(
                    window.get_zen_active(),
                    "Escape closes the selection dialog before Zen",
                );
                true
            }),
        ),
        (
            "toggle off after closing the selection dialog",
            Box::new(|_, window, _| {
                if !window.get_overlay().is_empty() || !report().transcript_focused {
                    return false;
                }
                toggle();
                true
            }),
        ),
        (
            "shortcut restores open sidebar and draft",
            Box::new(move |app, window, elapsed| {
                if elapsed < Duration::from_millis(300) {
                    return false;
                }
                check(
                    !window.get_zen_active()
                        && report().composer_focused
                        && app.active_draft() == "A draft to keep",
                    "shortcut exits to the same focused draft",
                );
                check(
                    (transcript(), chrome()) == baseline.get(),
                    "shortcut restores the exact open-sidebar geometry",
                );
                toggle();
                true
            }),
        ),
        (
            "leave with Escape while the sidebar preference is open",
            Box::new(|_, _, _| {
                if !report().transcript_focused {
                    return false;
                }
                headless::press(Key::Escape);
                true
            }),
        ),
        (
            "Escape restores open sidebar and composer focus",
            Box::new(move |app, window, elapsed| {
                if elapsed < Duration::from_millis(250) {
                    return false;
                }
                check(
                    !window.get_zen_active()
                        && report().composer_focused
                        && (transcript(), chrome()) == open_escape.get(),
                    "Escape restores the exact open-sidebar geometry and composer focus",
                );
                crate::look::set_pref(&app_now(), window, "chatheader", "off");
                crate::look::set_pref(&app_now(), window, "shortcutbar", "off");
                window.set_sidebar_visible(false);
                app.focus_transcript();
                true
            }),
        ),
        (
            "enter from the transcript",
            Box::new(move |_, window, elapsed| {
                if elapsed < Duration::from_millis(300) || !report().transcript_focused {
                    return false;
                }
                check(
                    chrome() == [false, true, false, true, false, true],
                    &format!("alternate preferences are in effect: {:?}", chrome()),
                );
                closed.set((transcript(), chrome()));
                toggle();
                full_canvas(window);
                ctrl("b");
                check(
                    !window.get_sidebar_visible(),
                    "Ctrl+B leaves the underlying sidebar state alone in Zen",
                );
                headless::press(Key::End);
                headless::press(Key::PageUp);
                true
            }),
        ),
        (
            "scroll with arrow keys",
            Box::new(move |_, _, elapsed| {
                if elapsed < Duration::from_millis(300) {
                    return false;
                }
                alternate_offset.set(report().offset);
                headless::press(Key::UpArrow);
                true
            }),
        ),
        (
            "Up scrolls",
            Box::new(move |_, _, elapsed| {
                if elapsed < Duration::from_millis(300) {
                    return false;
                }
                check(
                    report().offset > closed_baseline_scroll.get() + 1.,
                    "Up scrolls in Zen",
                );
                closed_baseline_scroll.set(report().offset);
                headless::press(Key::DownArrow);
                true
            }),
        ),
        (
            "Down scrolls",
            Box::new(move |_, _, elapsed| {
                if elapsed < Duration::from_millis(300) {
                    return false;
                }
                check(
                    report().offset < end_scroll.get() - 1.,
                    "Down scrolls in Zen",
                );
                headless::press(Key::Escape);
                true
            }),
        ),
        (
            "Escape restores closed sidebar, header and footer preferences",
            Box::new(move |_, window, elapsed| {
                if elapsed < Duration::from_millis(300) {
                    return false;
                }
                check(
                    !window.get_zen_active() && report().transcript_focused,
                    "Escape exits with the transcript focused",
                );
                check(
                    (transcript(), chrome()) == closed_baseline.get(),
                    "Escape restores the exact closed-sidebar geometry",
                );
                toggle();
                true
            }),
        ),
        (
            "leave with the shortcut while the sidebar preference is closed",
            Box::new(|_, _, elapsed| {
                if elapsed < Duration::from_millis(250) {
                    return false;
                }
                toggle();
                true
            }),
        ),
        (
            "shortcut restores closed sidebar and transcript focus",
            Box::new(move |_, window, elapsed| {
                if elapsed < Duration::from_millis(250) {
                    return false;
                }
                check(
                    !window.get_zen_active()
                        && report().transcript_focused
                        && (transcript(), chrome()) == closed_shortcut.get(),
                    "shortcut restores the exact closed-sidebar geometry and transcript focus",
                );
                toggle();
                ctrl("k");
                true
            }),
        ),
        (
            "exit through the command palette",
            Box::new(|app, _, elapsed| {
                if elapsed < Duration::from_millis(250) {
                    return false;
                }
                check(app.switcher.borrow().open, "Ctrl+K is available in Zen");
                headless::type_text("distraction free");
                true
            }),
        ),
        (
            "select the matched Zen command",
            Box::new(|app, window, elapsed| {
                if elapsed < Duration::from_millis(250) {
                    return false;
                }
                let zen = app
                    .switcher
                    .borrow()
                    .items
                    .iter()
                    .position(|item| item.target == "toggle-zen-reading");
                let Some(index) = zen else {
                    check(false, "the palette finds Zen reading mode by its alias");
                    return true;
                };
                // The appearance setting can also match these words.
                let delta = index as i32 - window.get_switcher_current();
                let key = if delta < 0 {
                    Key::UpArrow
                } else {
                    Key::DownArrow
                };
                for _ in 0..delta.unsigned_abs() {
                    headless::press(key);
                }
                check(
                    window.get_switcher_current() == index as i32,
                    "the palette finds Zen reading mode by its alias and the keyboard selects it",
                );
                headless::press(Key::Return);
                true
            }),
        ),
        (
            "palette restored the chat",
            Box::new(|_, window, elapsed| {
                if elapsed < Duration::from_millis(250) {
                    return false;
                }
                check(
                    !window.get_zen_active()
                        && report().transcript_focused
                        && !window.get_sidebar_visible(),
                    &format!(
                        "the palette exits back to the chat: Zen {}, transcript focused {}, sidebar {}, palette open {}",
                        window.get_zen_active(),
                        report().transcript_focused,
                        window.get_sidebar_visible(),
                        window.get_switcher_open()
                    ),
                );
                headless::press("?");
                true
            }),
        ),
        (
            "discover Zen in keyboard help",
            Box::new(|_, window, _| {
                if window.get_overlay() != "help" {
                    return false;
                }
                let help = window.global::<crate::DialogsBridge>().get_help_groups();
                check(
                    help.iter().any(|group| {
                        group
                            .items
                            .iter()
                            .any(|hint| hint.label == "Zen reading mode")
                    }),
                    "Keyboard Help lists Zen reading mode",
                );
                headless::press(Key::Escape);
                headless::press_with(&[Key::Control, Key::Alt], ",");
                true
            }),
        ),
        (
            "discover Zen in keyboard shortcuts",
            Box::new(|_, window, _| {
                if window.get_overlay() != "keymap" {
                    return false;
                }
                headless::press(Key::RightArrow);
                let editor = window.global::<crate::KeymapBridge>();
                check(
                    editor.get_rows().iter().any(|row| {
                        row.action == "toggle-zen-reading" && row.keys == "Ctrl+Shift+F11"
                    }),
                    "the key bindings editor lists the chord in its Chats context",
                );
                true
            }),
        ),
    ]);
}
