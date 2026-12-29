//! What the keyboard map's actions do (Main.qml `runCommand`), and where
//! the keyboard is, which picks the map's state.


pub(crate) mod dispatch;
mod switcher_ops;

pub fn run(app: &std::rc::Rc<App>, window: &AppWindow, action: &str) -> bool {
    crate::control::registry::DesktopCommandRegistry::shortcut(app, window, action)
}
pub use switcher_ops::{
    close_overlay, close_switcher, keymap_import, open_overlay, open_picker,
    open_switcher, refresh_keys, refresh_switcher, roster_note, save_overrides, switcher_adjusted,
    switcher_chosen, switcher_moved, switcher_tab, toggle_explanations,
};

use switcher_ops::surface_takes_keyboard;

use clarp_core::tr;
use slint::{ComponentHandle, Model};

use crate::keymap::{self, Facts};
use crate::{App, AppWindow, Focus, Hint};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ReadingFocus {
    #[default]
    Transcript,
    Composer,
    Sidebar,
    Search,
}

impl ReadingFocus {
    fn current(app: &App, window: &AppWindow) -> Self {
        match context(app, window) {
            "sidebar" => Self::Sidebar,
            "search" => Self::Search,
            "composer" if app.active_report().composer_focused => Self::Composer,
            _ => Self::Transcript,
        }
    }

    fn context(self) -> &'static str {
        match self {
            Self::Transcript => "pane",
            Self::Composer => "composer",
            Self::Sidebar => "sidebar",
            Self::Search => "search",
        }
    }
}

/// Focus can return to the composer only while it still shows the same draft.
pub(crate) struct ReadingOrigin {
    focus: ReadingFocus,
    pane: slint::SharedString,
    session: String,
}

impl ReadingOrigin {
    fn restore(&self, pane: &str, session: &str, sidebar_visible: bool) -> ReadingFocus {
        match self.focus {
            ReadingFocus::Composer if self.pane == pane && self.session == session => self.focus,
            ReadingFocus::Sidebar | ReadingFocus::Search if sidebar_visible => self.focus,
            _ => ReadingFocus::Transcript,
        }
    }
}

fn zen_available(app: &App, window: &AppWindow) -> bool {
    window.get_surface() == "chats" && (window.get_zen_reading()
        || (app.overlay.borrow().is_empty()
            && !crate::launch_view::is_instant_open()
            && !app.active_session().is_empty()
            && !app.engine.borrow().panes().active_is_artifact()))
}

fn toggle_zen_reading(app: &App, window: &AppWindow, origin: ReadingFocus) -> bool {
    if !zen_available(app, window) {
        return false;
    }
    if window.get_zen_reading() {
        window.set_zen_reading(false);
        let previous = app.zen_origin.borrow_mut().take();
        if !crate::find_view::focused(window) {
            let focus = previous.map_or(ReadingFocus::Transcript, |origin| {
                origin.restore(app.active_id().as_str(), &app.active_session(), window.get_sidebar_visible())
            });
            match focus {
                ReadingFocus::Composer => app.focus_composer(),
                ReadingFocus::Sidebar => window.invoke_focus_sidebar(),
                ReadingFocus::Search => window.invoke_focus_search(),
                ReadingFocus::Transcript => app.focus_transcript(),
            }
        }
    } else {
        crate::explorer_nav::cancel_preview();
        if !window.global::<crate::ChatMenu>().get_open().is_empty() {
            crate::chat_menu::close(window);
        }
        if !window.global::<crate::RowMenu>().get_session().is_empty() {
            window.global::<crate::RowMenu>().invoke_dismiss();
        }
        if crate::mention_view::is_open(app) {
            crate::mention_view::dismiss_active(app);
        }
        app.zen_origin.replace(Some(ReadingOrigin {
            focus: origin,
            pane: app.active_id(),
            session: app.active_session(),
        }));
        window.set_zen_reading(true);
        if !crate::find_view::focused(window) {
            app.focus_transcript();
        }
    }
    show_hints(app, window);
    true
}

/// The keyboard map's state for where the keyboard is now.
pub fn context(app: &App, window: &AppWindow) -> &'static str {
    // Link hints take every key while they show.
    if crate::link_hints::active() {
        return "hints";
    }
    // The key bindings editor takes every key (it says which in the bar).
    if !app.switcher.borrow().open && *app.overlay.borrow() == "keymap" {
        return "keymap";
    }
    // The font picker takes its keys; letters type into its search.
    if !app.switcher.borrow().open && *app.overlay.borrow() == crate::font_view::OVERLAY {
        return "fonts";
    }
    // The processes panel moves, opens and stops with its own keys.
    if !app.switcher.borrow().open && *app.overlay.borrow() == crate::processes_view::OVERLAY {
        return "processes";
    }
    // An agent's publications move, filter and open with their own keys.
    if !app.switcher.borrow().open && *app.overlay.borrow() == crate::publications_view::OVERLAY {
        return "publications";
    }
    // The Story viewer handles Left/Right/Space/Esc directly.
    if !app.switcher.borrow().open && *app.overlay.borrow() == crate::stories_view::OVERLAY {
        return "stories";
    }
    if app.switcher.borrow().open || !app.overlay.borrow().is_empty() {
        // ---- launch dialogs: the hub has its own keyboard state.
        if !app.switcher.borrow().open && *app.overlay.borrow() == crate::launch_view::HUB {
            return "launch";
        }
        if !app.switcher.borrow().open && crate::profile_view::transit_open(app, window) {
            return "transit";
        }
        // The agent profile: its rows, sections and layers by key.
        if !app.switcher.borrow().open && crate::profile_view::keyboard(app, window) {
            return "profile";
        }
        // Docked right-hand Artifacts side panel keeps the chat live and interactive:
        // when the user clicks into the composer, sidebar, or search while docked,
        // those regions keep their own keyboard context.
        let docked_panel = !app.switcher.borrow().open
            && matches!(app.overlay.borrow().as_str(), "report" | crate::block_view::OVERLAY)
            && crate::artifact_panel::is_open(window)
            && !crate::artifact_panel::is_fullscreen(window);
        if docked_panel {
            if window.get_search_focused() {
                return "search";
            }
            if app.active_report().composer_focused || window.global::<crate::ArtifactBridge>().get_editing() {
                return "composer";
            }
            if window.get_sidebar_focused() {
                return "sidebar";
            }
            // When the artifact view is mounted as a first-class workspace pane,
            // it participates in normal pane navigation & movement shortcuts.
            if window.get_surface() == "chats" && app.engine.borrow().panes().find_artifact_pane().is_some() {
                return "pane";
            }
        }
        return "modal";
    }
    match window.get_surface().as_str() {
        "updates" => return "updates",
        "artifacts" if window.get_artifacts_library_search_focused() => return "artifacts-search",
        "artifacts" => return "artifacts",
        "goals" | "janitors" | "terminal" | "explorer" | "processes" => return "hub",
        "intentions" if window.get_intentions_search_focused() => return "intentions-search",
        "intentions" => return "intentions",
        "dashboards" => return "dashboards",
        "organization" => return "organization",
        "settings" if window.get_settings_search_focused() => return "settings-search",
        "settings" => return "settings",
        _ => {}
    }
    if window.get_search_focused() {
        "search"
    } else if crate::find_view::focused(window) && window.get_surface() == "chats" {
        // The find bar's field: its own keys, then the composer's.
        "find"
    } else if app.active_report().composer_focused || window.global::<crate::ArtifactBridge>().get_editing() || typing_in_chats(window) {
        // A card's answer field types like the composer.
        "composer"
    } else if window.get_sidebar_focused() {
        "sidebar"
    } else {
        "pane"
    }
}

/// A text field in the chats has the keyboard, known the moment it does: a
/// pane reports its composer's focus a frame later, and keys typed straight
/// after a click on the composer (in Normal mode) would otherwise go to
/// Normal mode instead of the draft.
fn typing_in_chats(window: &AppWindow) -> bool {
    window.get_text_input_focused() && window.get_surface() == "chats" && !window.get_sidebar_focused()
}

fn facts(app: &App, window: &AppWindow) -> Facts {
    let engine = app.engine.borrow();
    let selected = engine.selected_session();
    Facts {
        attention: !crate::triage::attention_queue(&engine).is_empty(),
        agent: !selected.is_empty() && !selected.starts_with("pair:"),
        rows: window.get_chats().row_count() > 0,
        can_send: engine.can_send(selected),
        // The Host's word, or its live items' while they say it works.
        busy: engine.roster().find(selected).is_some_and(|a| matches!(a.latest_state.as_str(), "thinking" | "tool" | "compacting"))
            || crate::live_view::status(&engine, selected).1,
        playing: crate::platform::audio::with(|audio| audio.playing()).unwrap_or(false),
        behind: !app.active_report().at_end,
        folds: window.get_chats().iter().any(|c| c.fold_count > 0),
        artifacts: crate::artifacts_view::has_cards(app),
        artifact: crate::artifacts_view::selected(app).is_some(),
        layout_warning: !window.get_save_warning().is_empty(),
        work: engine.roster().find(selected).is_some_and(|a| engine.roster().running_work(a) > 0),
        queued: crate::queue_strip::first_waiting(&engine, selected).is_some(),
    }
}

/// The user's own key bindings, from settings.
pub fn overrides(app: &App) -> keymap::Overrides {
    overrides_of(&app.engine.borrow())
}

pub fn overrides_of(engine: &clarp_engine::Engine) -> keymap::Overrides {
    engine.settings().get("keymap/bindings").map(keymap::from_settings).unwrap_or_default()
}

/// The region that has the keyboard now, or the one that last had it (a
/// dialog gives the keyboard back to it).
pub fn keyboard_region(app: &App, window: &AppWindow) -> &'static str {
    region(app, window).unwrap_or_else(|| LAST_REGION.with(std::cell::Cell::get))
}

/// The region that has the keyboard, if one does (none while the window
/// is behind another).
fn region(app: &App, window: &AppWindow) -> Option<&'static str> {
    let report = app.active_report();
    if window.get_search_focused() {
        Some("search")
    } else if report.composer_focused {
        Some("composer")
    } else if window.get_sidebar_focused() {
        Some("sidebar")
    } else if report.transcript_focused {
        Some("pane")
    } else {
        None
    }
}

thread_local! {
    /// The region that last had the keyboard.
    static LAST_REGION: std::cell::Cell<&'static str> = const { std::cell::Cell::new("composer") };
}

/// True when the currently focused Slint item is alive and visible along its
/// entire parent chain (catches focus trapped inside hidden surfaces/panes).
fn has_live_visible_focus(window: &AppWindow) -> bool {
    use i_slint_core::item_tree::ParentItemTraversalMode;
    let inner = i_slint_core::window::WindowInner::from_pub(window.window());
    let Some(mut item) = inner.focus_item.borrow().upgrade() else {
        return false;
    };
    loop {
        if !item.is_visible() {
            return false;
        }
        match item.parent_item(ParentItemTraversalMode::StopAtPopups) {
            Some(parent) => item = parent,
            None => return true,
        }
    }
}

/// The window is in front again (or a key arrived) and nothing in it has
/// the keyboard: the region that last had it gets it back.
pub fn regain_keyboard(app: &App, window: &AppWindow) {
    // A blocking modal dialog keeps its own focus; non-blocking docked/pane
    // artifact views still recover focus if it was dropped across window switches.
    let overlay = app.overlay.borrow().clone();
    let blocking_overlay = !overlay.is_empty()
        && !(matches!(overlay.as_str(), "report" | crate::block_view::OVERLAY)
            && crate::artifact_panel::is_open(window)
            && !crate::artifact_panel::is_fullscreen(window));
    if blocking_overlay {
        return;
    }
    // What has the keyboard must be shown along its full parent chain: a key
    // for something hidden (the chats' composer behind Updates, or an inactive
    // workspace pane) goes nowhere, not even to the window's own keys (#846).
    if has_live_visible_focus(window) {
        return;
    }
    if app.switcher.borrow().open {
        eprintln!("clarp-slint: keyboard: nothing shown had the keyboard; giving it back to the switcher");
        window.invoke_focus_switcher();
        return;
    }
    if surface_takes_keyboard(window) {
        eprintln!("clarp-slint: keyboard: nothing shown had the keyboard; giving it back to {}", window.get_surface());
        return;
    }
    if app.engine.borrow().panes().active_is_artifact() && crate::artifact_panel::is_open(window) {
        eprintln!("clarp-slint: keyboard: nothing shown had the keyboard; giving it back to the artifact pane");
        window.invoke_focus_artifact_panel();
        return;
    }
    if window.get_zen_active() {
        app.focus_transcript();
        return;
    }
    let region = LAST_REGION.with(std::cell::Cell::get);
    eprintln!("clarp-slint: keyboard: nothing had the keyboard; giving it back to the {region}");
    match region {
        "search" => window.invoke_focus_search(),
        "sidebar" => window.invoke_focus_sidebar(),
        "pane" => app.focus_transcript(),
        _ => app.focus_composer(),
    }
}

/// Updates the shortcut bar for where the keyboard is.
pub fn show_hints(app: &App, window: &AppWindow) {
    if let Some(region) = region(app, window) {
        LAST_REGION.with(|r| r.set(region));
    }
    let state = context(app, window);
    let overrides = overrides(app);
    let card_keys = if state == "pane" { crate::artifacts_view::selected_hints(app) } else { None };
    // Runs on every scroll report: the defaults are spelled without
    // resolving the map again.
    let shown = |action: &str, default: &str| keymap::shown_or(state, action, &overrides, default);
    let bound: Vec<keymap::Binding> = keymap::hints(state, &overrides, facts(app, window))
        .into_iter()
        // The keyboard's card says what its keys do (below).
        .filter(|b| card_keys.is_none() || !b.action.starts_with("artifact-") || b.action == "artifact-previous")
        .filter(|b| b.action != "artifact-open")
        .collect();
    // Each hint's action, beside it (the labels are in the app's language).
    let mut hints: Vec<Hint> = bound
        .iter()
        .map(|b| Hint {
            // J and K both walk the cards; the hints' digits are their numbers.
            keys: if b.action == "artifact-previous" {
                format!("{}/{}", shown("artifact-next", "J"), shown("artifact-previous", "K")).trim_matches('/').into()
            } else if b.action == "hint-digit" {
                match crate::link_hints::count() {
                    1 => "1".into(),
                    n => format!("1-{n}").into(),
                }
            } else {
                // The user's own key leads.
                b.keys.first().map(|k| keymap::display(k)).unwrap_or_default().into()
            },
            label: if b.action == "toggle-preview" {
                if app.engine.borrow().settings().boolean("explorer/livePreview", false) {
                    // i18n: shortcut bar, the explorer's live preview key while the preview is on
                    tr!("Preview: on").into()
                } else {
                    // i18n: shortcut bar, the explorer's live preview key while the preview is off
                    tr!("Preview: off").into()
                }
            } else {
                b.label.as_str().into()
            },
        })
        .collect();
    if let Some(keys) = card_keys {
        let at = bound.iter().position(|b| b.action == "artifact-previous").map_or(0, |i| i + 1);
        for (offset, (keys, label)) in keys.into_iter().enumerate() {
            hints.insert(at + offset, Hint { keys: keys.into(), label: label.into() });
        }
    }
    // From the composer, the way onto the chat's cards.
    if state == "composer" && crate::artifacts_view::has_cards(app) && !window.global::<crate::ArtifactBridge>().get_editing() {
        let keys = format!("{} {}", shown("escape", "Esc"), keymap::shown_or("pane", "artifact-previous", &overrides, "K"));
        // i18n: shortcut bar in the composer, the keys that move the keyboard onto the chat's cards (noun: the artifact cards)
        hints.push(Hint { keys: keys.trim().into(), label: tr!("Cards").into() });
    }
    if state == "keymap" {
        hints = crate::keymap_view::hints(app, window).into_iter().map(|(keys, label)| Hint { keys: keys.into(), label: label.into() }).collect();
    }
    if state == "processes" {
        hints = crate::processes_view::hints();
    }
    if state == "find" {
        hints = crate::find_view::hints();
    }
    if state == "publications" {
        hints = crate::publications_view::hints(window);
    }
    if state == "fonts" {
        hints = crate::font_view::hints();
    }
    if state == "profile" {
        hints = crate::profile_view::hints(app, window);
    }
    if state == "hints" && crate::link_hints::count() == 0 {
        // i18n: shortcut bar while link numbers show, when there is no link on screen to number
        hints = vec![Hint { keys: "".into(), label: tr!("No links on screen").into() }];
    }
    // Keep focus-aware controls in sync with keyboard routing.
    window.global::<crate::Keys>().set_context(if state == "find" { "composer" } else { state }.into());
    window.global::<Focus>().set_mode(state.into());
    // Every scroll report comes here: updating the persistent VecModel in place
    // keeps the shortcut bar untouched when hints are unchanged and updates
    // only changed entries otherwise.
    crate::model_sync::sync_model_rc(&window.get_hints(), hints, |m| window.set_hints(m));
}

thread_local! {
    static PRESSES: std::cell::RefCell<keymap::Presses> = std::cell::RefCell::new(keymap::Presses::default());
}

/// A key the window saw before any control: true when a binding ran.
pub fn shortcut(text: &str, control: bool, alt: bool, shift: bool, meta: bool, repeat: bool) -> bool {
    use crate::platform::keyboard;
    let start = keyboard::tracing().then(std::time::Instant::now);
    let used = run_shortcut(text, control, alt, shift, meta, repeat);
    if let Some(start) = start {
        let handler_us = start.elapsed().as_micros();
        let held = keyboard::Modifiers { control, alt, shift, meta };
        let effective = keyboard::effective_modifiers(held);
        let chord = keymap::chord(text, effective.shortcut_control(), effective.alt, effective.shift).unwrap_or_default();
        let (state, focus) = match (crate::app(), crate::window()) {
            (Some(app), Some(window)) => (context(&app, &window).to_string(), keyboard::focus_described(window.window())),
            _ => (String::new(), String::new()),
        };
        eprintln!("key-trace: pressed {} {held:?} effective={effective:?} repeat={repeat} chord={chord:?} state={state} -> {} handler_us={handler_us} (keyboard: {focus})", keyboard::code_points(text), if used { "taken" } else { "passed on" });
    }
    used
}

/// A key released, for `CLARP_KEY_TRACE`.
pub fn key_released(text: &str, control: bool, alt: bool, shift: bool, meta: bool) {
    use crate::platform::keyboard;
    if keyboard::tracing() {
        eprintln!("key-trace: released {} {:?}", keyboard::code_points(text), keyboard::Modifiers { control, alt, shift, meta });
    }
}

fn run_shortcut(text: &str, control: bool, alt: bool, shift: bool, meta: bool, repeat: bool) -> bool {
    // Every key is someone at this window (headless too, where winit is not).
    crate::platform::desktop::note_input();
    use crate::platform::{clipboard::Request, keyboard};
    let held = keyboard::Modifiers { control, alt, shift, meta };
    if keyboard::is_modifier(text) {
        keyboard::modifier_key_seen();
        return false;
    }
    let effective = keyboard::effective_modifiers(held);
    let (Some(app), Some(window)) = (crate::app(), crate::window()) else { return false };
    // Every key goes to the page in a handed-over browser.
    if crate::handoff_view::is_open(&app) && !app.switcher.borrow().open {
        return false;
    }
    let control = effective.shortcut_control();
    let keyboard::Modifiers { alt, shift, .. } = effective;

    // Copy a selection before stop-agent, even if only the compositor saw Ctrl.
    let is_insert = text == slint::SharedString::from(slint::platform::Key::Insert).as_str();
    let copy = control && !alt && (text.eq_ignore_ascii_case("c") || is_insert);
    let paste = effective.control && !alt && !shift && text.eq_ignore_ascii_case("v");
    let paste_text = shift && !control && !alt && is_insert;
    let cut = effective.control && !alt && !shift && text.eq_ignore_ascii_case("x");
    let handled = if copy {
        keyboard::copy_focused_selection(window.window())
    } else if paste || paste_text {
        let request = if paste && app.active_report().composer_focused { Request::ImageOrText } else { Request::Text };
        keyboard::paste_into_focused_text(window.window(), &app, request)
    } else {
        cut && keyboard::cut_focused_selection(window.window())
    };
    if handled {
        keyboard::release_stale(held, effective);
        return true;
    }
    if keyboard::correct(text, held, effective) {
        return true;
    }
    // Give Ctrl+C without a selection its normal binding. If no binding
    // takes an injected clipboard chord, don't type its letter into a draft.
    route_shortcut(app, window, text, effective, repeat)
        || (!held.control && effective.control && (copy || paste || cut))
}

fn route_shortcut(app: std::rc::Rc<App>, window: AppWindow, text: &str, effective: crate::platform::keyboard::Modifiers, repeat: bool) -> bool {
    let control = effective.shortcut_control();
    let crate::platform::keyboard::Modifiers { alt, shift, meta, .. } = effective;
    if crate::modules_view::visible(&window)
        && !window.global::<crate::ModulesBridge>().get_editor().id.is_empty()
        && !control && !alt && !meta
    {
        if text == slint::SharedString::from(slint::platform::Key::Escape).as_str() {
            if !app.engine.borrow().modules().busy() {
                crate::modules_view::clear_editor(&window);
            }
            return true;
        }
        // Keep normal text, Tab, and selector navigation with the editor.
        return false;
    }
    let Some(chord) = keymap::chord(text, control, alt, shift) else { return false };
    if context(&app,&window)=="hub" && !app.switcher.borrow().open {
        match chord.as_str(){
            "Escape" => return run(&app,&window,"chats"),
            "Ctrl+C" if window.get_surface()=="terminal" => {
                window.global::<crate::HubBridge>().invoke_hub_action("interrupt".into(),"".into());
                return true;
            }
            "Ctrl+R" if window.get_surface()!="terminal" => {
                window.global::<crate::HubBridge>().invoke_hub_action("refresh".into(),"".into());
                return true;
            }
            _ if !control && !alt => return false,
            _ => {}
        }
    }
    // While editing a reader query the field owns movement, deletion,
    // digits, Enter and Escape. Do not open an adjacent artifact instead.
    let panel = window.global::<crate::ArtifactPanelBridge>();
    if panel.get_reader_active() && panel.get_reader_typing() && !app.switcher.borrow().open {
        match chord.as_str() {
            "Ctrl+F" | "Escape" => return crate::artifact_panel::key(&app, &window, &chord),
            _ => return false,
        }
    }
    let native = window.global::<crate::NativeBridge>();
    let canvas = panel.get_open() && panel.get_mode() == "native_ui" && panel.get_aux_tab() == "canvas";
    if !app.switcher.borrow().open && (canvas || window.get_surface() == "dashboards")
        && matches!(app.overlay.borrow().as_str(), "" | "report")
    {
        if canvas && chord == "Escape" && !native.get_recipient().is_empty() {
            native.invoke_answer_send(false);
            window.invoke_focus_artifact_panel();
            return true;
        }
        if canvas && chord == "Escape" && native.get_saving() {
            native.invoke_cancel_naming();
            window.invoke_focus_artifact_panel();
            return true;
        }
        if native.get_keyboard() && chord != "Escape" && chord != "F5" && !alt
            && (!control || matches!(chord.as_str(), "Ctrl+A" | "Ctrl+C" | "Ctrl+V" | "Ctrl+X" | "Ctrl+Z" | "Ctrl+Y"))
        {
            return false;
        }
        if canvas && window.get_artifact_panel_focused() &&
            matches!(chord.as_str(), "Tab" | "Shift+Tab" | "Up" | "Down" | "Home" | "End" | "PageUp" | "PageDown") {
            return false;
        }
    }
    // Cmd+C, Cmd+V, Cmd+Q... on a Mac are the text field's and the system's.
    if crate::platform::keyboard::left_to_the_system(&chord, effective) {
        return false;
    }
    // Ctrl+C on an idle agent passes through instead of firing stop-agent.
    if chord == "Ctrl+C" && !facts(&app, &window).busy {
        return false;
    }
    let state = context(&app, &window);
    let reader_key = chord == "Ctrl+F" || (chord == "Escape" && panel.get_reader_active());
    // Clicking the source can focus its input without activating its pane.
    // Let the actual input win over a stale pane or chat focus notification.
    // In Edit the panel passes Ctrl+F through to that input.
    if reader_key && panel.get_open() && panel.get_showing_source()
        && !app.switcher.borrow().open && state != "hints"
        && matches!(app.overlay.borrow().as_str(), "" | "report" | crate::block_view::OVERLAY)
        && has_live_visible_focus(&window)
    {
        use i_slint_core::accessibility::AccessibleStringProperty;
        let inner = i_slint_core::window::WindowInner::from_pub(window.window());
        let id = inner.focus_item.borrow().upgrade()
            .and_then(|item| item.accessible_string_property(AccessibleStringProperty::Id));
        if id.as_deref() == Some("block-view-code") {
            return crate::artifact_panel::key(&app, &window, &chord);
        }
    }
    if state == "find" && crate::find_view::key(&app, &window, &chord) {
        show_hints(&app, &window);
        return true;
    }
    // The field's own editing keys (copy, paste, select all, undo) stay
    // the field's; past them it types as the composer does.
    if state == "find" && ["Ctrl+A", "Ctrl+C", "Ctrl+V", "Ctrl+X", "Ctrl+Z", "Ctrl+Y"].contains(&chord.as_str()) {
        return false;
    }
    let state = if state == "find" { "composer" } else { state };
    // In an invitation the query separator is part of the link. The
    // organization surface otherwise binds it to keyboard help.
    if state == "organization" && chord == "?" {
        let inner = i_slint_core::window::WindowInner::from_pub(window.window());
        if let Some(item) = inner.focus_item.borrow().upgrade()
            && let Some(input) = item.downcast::<i_slint_core::items::TextInput>()
            && !input.as_pin_ref().read_only()
        {
            return false;
        }
    }
    // ? again closes the key help, as Escape does.
    if chord == "?" && *app.overlay.borrow() == crate::help_view::OVERLAY {
        close_overlay(&app, &window);
        return true;
    }
    if state == "keymap" {
        let used = crate::keymap_view::key(&app, &window, text, &chord, !control && !alt);
        return used;
    }
    if state == "fonts" {
        let used = crate::font_view::key(&app, &window, &chord);
        show_hints(&app, &window);
        return used;
    }
    if state == "publications" {
        let used = crate::publications_view::key(&app, &window, &chord);
        show_hints(&app, &window);
        return used;
    }
    if state == "stories" {
        let used = crate::stories_view::key(&app, &window, &chord);
        show_hints(&app, &window);
        return used;
    }
    // A workspace canvas is its own active pane, with no report overlay.
    // Its focus request can precede Slint's focused-property notification.
    // Route Find to that pane without stealing input from a chat or sidebar.
    let in_canvas = reader_key
        && window.get_surface() == "chats"
        && app.overlay.borrow().is_empty()
        && app.engine.borrow().panes().active_is_artifact();
    let panel_owns_keys = crate::artifact_panel::is_fullscreen(&window)
        || window.get_artifact_panel_focused()
        || ((in_canvas || matches!(app.overlay.borrow().as_str(), "report" | crate::block_view::OVERLAY))
            && !window.get_search_focused()
            && !app.active_report().composer_focused
            && !window.global::<crate::ArtifactBridge>().get_editing()
            && !window.get_sidebar_focused());
    if !app.switcher.borrow().open
        && crate::artifact_panel::is_open(&window)
        && panel_owns_keys
        && crate::artifact_panel::key(&app, &window, &chord)
    {
        show_hints(&app, &window);
        return true;
    }
    if state == "processes" {
        // The key that opened it closes it again.
        let opener = ["workspace", "updates"].iter().any(|s| keymap::action_for(s, &chord, &overrides(&app), facts(&app, &window)) == Some("agent-processes"));
        let used = if opener {
            close_overlay(&app, &window);
            true
        } else {
            crate::processes_view::key(&app, &window, &chord)
        };
        show_hints(&app, &window);
        return used;
    }
    if window.get_zen_active() && chord == "Escape" && state == "pane" {
        return repeat || run(&app, &window, "escape");
    }
    // A double press runs on its second press; the first did its own thing.
    let window_ms = keymap::double_press_window(app.engine.borrow().settings().get("keymap/doublePressMs").and_then(serde_json::Value::as_i64));
    let second = PRESSES.with(|p| p.borrow_mut().press(&chord, std::time::Instant::now(), window_ms, repeat));
    if second && state != "hints"
        && let Some(action) = keymap::double_action(state, &chord, &overrides(&app), facts(&app, &window))
    {
        let ran = run(&app, &window, action);
        show_hints(&app, &window);
        return ran;
    }
    // The search page's tabs: Ctrl+1/2/3, and Tab / Shift+Tab to step.
    if state == "modal" && app.switcher.borrow().open && app.switcher.borrow().messages_only && app.switcher.borrow().picker.is_empty() {
        let tab = app.switcher.borrow().tab;
        let next = match chord.as_str() {
            "Ctrl+1" => Some(0),
            "Ctrl+2" => Some(1),
            "Ctrl+3" => Some(2),
            "Tab" => Some((tab + 1) % 3),
            "Shift+Tab" => Some((tab + 2) % 3),
            _ => None,
        };
        if let Some(next) = next {
            switcher_tab(&app, &window, next);
            return true;
        }
    }
    // The switcher's own key for message search (Ctrl+F, as bound) turns it
    // into message search, with the words already typed: the key is not lost
    // to the text field, and the words are not typed twice.
    if state == "modal"
        && app.switcher.borrow().open
        && app.switcher.borrow().picker.is_empty()
        && !app.switcher.borrow().messages_only
        && matches!(keymap::action_for("main", &chord, &overrides(&app), facts(&app, &window)), Some("search-messages" | "find-in-chat"))
    {
        let query = app.switcher.borrow().query.clone();
        run(&app, &window, "search-messages");
        if !query.is_empty() {
            app.switcher.borrow_mut().query = query.clone();
            window.invoke_set_switcher_query(query.into());
            refresh_switcher(&app, &window);
        }
        show_hints(&app, &window);
        return true;
    }
    if state == "hints" {
        let action = keymap::action_for(state, &chord, &overrides(&app), facts(&app, &window));
        let used = crate::link_hints::key(&window, action, &chord);
        show_hints(&app, &window);
        return used;
    }
    let Some(action) = keymap::action_for(state, &chord, &overrides(&app), facts(&app, &window)) else { return false };
    if action == "toggle-zen-reading" && repeat {
        return true;
    }
    // The digit is the answer: 1 is the card's first.
    if action == "artifact-choose" {
        let Some(id) = crate::artifacts_view::selected(&app) else { return false };
        let index = chord.parse::<i32>().map_or(-1, |n| n - 1);
        // The chosen answer's digit again sends it.
        let chosen = crate::artifacts_view::card_item(&app, &id).is_some_and(|c| c.pending && c.chosen == index && !c.editing);
        if chosen {
            crate::artifacts_view::send(&app, &id);
        } else {
            crate::artifacts_view::choose(&app, &id, index);
        }
        show_hints(&app, &window);
        return true;
    }
    // The digit is the profile's section (the cards' titles show which).
    if action == "profile-section" {
        crate::profile_view::key(&window, action, chord.parse().ok());
        show_hints(&app, &window);
        return true;
    }
    let ran = run(&app, &window, action);
    if !matches!(action, "agent-next" | "agent-previous") {
        show_hints(&app, &window);
    }
    ran
}


#[cfg(test)]
mod reading_tests {
    use super::{ReadingFocus, ReadingOrigin};

    #[test]
    fn zen_restores_focus_only_to_the_same_draft_or_a_visible_sidebar() {
        let mut origin = ReadingOrigin {
            focus: ReadingFocus::Composer,
            pane: "pane-a".into(),
            session: "chat-a".into(),
        };
        assert_eq!(origin.restore("pane-a", "chat-a", false), ReadingFocus::Composer);
        assert_eq!(origin.restore("pane-a", "chat-b", true), ReadingFocus::Transcript);
        assert_eq!(origin.restore("pane-b", "chat-a", true), ReadingFocus::Transcript);
        for focus in [ReadingFocus::Sidebar, ReadingFocus::Search] {
            origin.focus = focus;
            assert_eq!(origin.restore("pane-a", "chat-a", false), ReadingFocus::Transcript);
            assert_eq!(origin.restore("pane-a", "chat-a", true), focus);
        }
    }
}
