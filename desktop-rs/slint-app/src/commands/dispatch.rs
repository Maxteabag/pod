use std::rc::Rc;

use clarp_core::chat_key::ChatKey;
use clarp_core::org_client::Act;
use clarp_core::panes::Content;
use clarp_core::tr;
use clarp_engine::Change;
use slint::{ComponentHandle, Model};

use crate::app::events::{pump_pending, show_chat};
use crate::{App, AppWindow, pump_now};
use super::switcher_ops::{apply_setting, close_picker, surface_takes_keyboard};
use super::{
    close_overlay, close_switcher, context, open_overlay, open_switcher, refresh_switcher,
    toggle_explanations,
};

/// Runs `action`; false for one this app does not do yet, so the key
/// reaches the focused control instead.
pub fn run(app: &Rc<App>, window: &AppWindow, action: &str) -> bool {
    if let Some(tile) = action.strip_prefix("activity/") {
        return crate::control::menu::activate(app, window, tile);
    }
    if action == "nav/settings/activity" {
        crate::control::menu::prime(app, true);
    }
    if let Some(route) = action.strip_prefix("nav/") {
        return crate::control::routes::open(app, window, route).is_ok();
    }
    // The window handles shortcuts before the menu's focus scope. Escape
    // belongs to the open menu, even when a chat error is also visible.
    if action == "escape" && !window.global::<crate::RowMenu>().get_session().is_empty() {
        window.global::<crate::RowMenu>().invoke_dismiss();
        return true;
    }
    // Settings → Confirm stop and release asks first.
    if crate::look::confirm_first(app, window, action) {
        return true;
    }
    // The text size or the window's scale changed by the user: the chats
    // resizing with it are theirs (unasked.rs).
    if action.starts_with("chat-zoom-") || action.starts_with("pref-set:") || matches!(action, "ui-larger" | "ui-smaller" | "ui-reset") {
        crate::scroll_journal::input_all();
    }
    // `:set`, the settings file, reset all, the chat zoom.
    if let Some(ran) = crate::look::run(app, window, action) {
        return ran;
    }
    // ---- launch dialogs
    if let Some(ran) = crate::launch_view::run(app, window, action).or_else(|| crate::agent_dialogs_view::run(app, window, action)) {
        return ran;
    }
    let selected = app.engine.borrow().selected_session().to_owned();
    let mut layout_changed = false;
    match action {
        "chatheader" => {
            crate::settings_view::change(app, window, "chatheader", 1);
        }
        "shortcut-bar" => {
            let next = if window.global::<crate::Look>().get_keyboard_hints() { "off" } else { "on" };
            crate::look::set_pref(app, window, "shortcutbar", next);
        }
        "switcher" => open_switcher(app, window),
        "toggle-zen-reading" => return super::toggle_zen_reading(app, window, super::ReadingFocus::current(app, window)),
        "link-hints" => {
            crate::link_hints::start(app, window);
        }
        // Ctrl+R: the recent agents, newest first; Enter on the first row
        // goes back to the chat before this one.
        "recent-agents" => {
            open_switcher(app, window);
            app.switcher.borrow_mut().recent_only = true;
            // i18n: Ctrl+R recent agents list, placeholder of the search field
            window.set_switcher_placeholder(tr!("Recent agents").into());
            // i18n: Ctrl+R recent agents list, shown when there is no other agent to go back to
            window.set_switcher_empty(tr!("No other recent agents").into());
            refresh_switcher(app, window);
        }
        "escape" if app.switcher.borrow().open && !app.switcher.borrow().picker.is_empty() => close_picker(app, window),
        "escape" if app.switcher.borrow().open => close_switcher(app, window, None),
        // The font picker: Escape puts the font back.
        "escape" if crate::font_view::is_open() => crate::font_view::act(app, window, "cancel"),
        "choose-font" => crate::font_view::open(app, window),
        "theme-studio" => crate::settings_view::change(app, window, action, 0),
        "reset-font" => {
            let theme = app.engine.borrow().reading_theme();
            app.engine.borrow_mut().set_font_override(&theme, None);
        }
        // The find bar closes on Escape from the chat it shows in.
        "escape" if crate::find_view::shown().is_some_and(|(pane, _)| pane == app.active_id().as_str()) && context(app, window) == "pane" => crate::find_view::close(app, window),
        // The composer's mention list closes before the composer is left.
        "escape" if crate::mention_view::is_open(app) => crate::mention_view::dismiss_active(app),
        // V in the chat: the whole loaded chat as plain text to select from.
        "select-text" => crate::select_text::open_conversation(app, window),
        // W in the chat (#702): the work of the message the keyboard is
        // on, or of the latest turn, opens or folds (Conversation view).
        "show-work" => {
            if !crate::artifacts_view::show_work(app) {
                return false;
            }
        }
        // C in the chat (#702): the other view, as the chat's own choice;
        // nothing on a Host without the views.
        "fork-message" => {
            if window.get_surface() != "chats" || !window.get_overlay().is_empty() || crate::launch_view::is_instant_open() {
                return false;
            }
            if !app.engine.borrow().branches_offered(&app.active_session()) { return false; }
            let id = app.marked_row();
            let revision = app.active_messages().and_then(|rows| {
                rows.iter().find(|row| row.id == id.as_str()).map(|row| row.branch_revision)
            }).unwrap_or_default();
            window.global::<crate::ChatMenu>().invoke_fork_from(app.active_id(), id.into(), revision);
        }
        "saved-chats" => {
            if !app.engine.borrow().history_offered(&app.active_session()) { return false; }
            if crate::launch_view::is_instant_open() || !window.get_overlay().is_empty() { return false; }
            if window.get_surface() != "chats" { super::run(app, window, "chats"); }
            window.global::<crate::ChatMenu>().invoke_open_history(app.active_id());
        }
        "copy-brief" => crate::app::wire::copy_brief(app, window),
        "chat-view" => {
            let session = app.active_session();
            if !app.engine.borrow_mut().toggle_chat_view(&session) {
                return false;
            }
        }
        // Ctrl+F in a chat: the find bar (message search where none is open).
        "find-in-chat" => {
            let menu = window.global::<crate::ChatMenu>();
            if !menu.get_open().is_empty() {
                menu.invoke_search_in_chat();
                return true;
            }
            if window.get_surface() != "chats" || !crate::find_view::open(app, window) {
                return super::run(app, window, "search-messages");
            }
        }
        // Ctrl+Shift+F (Ctrl+F with no chat open): message search, in the
        // switcher, with the find bar's words when it has the keyboard.
        "search-messages" => {
            let words = if crate::find_view::focused(window) { window.global::<crate::FindBridge>().get_text().to_string() } else { String::new() };
            open_switcher(app, window);
            app.switcher.borrow_mut().messages_only = true;
            app.switcher.borrow_mut().tab = 0;
            window.set_switcher_placeholder(crate::search_view::placeholder().into());
            window.set_switcher_empty("".into());
            if !words.trim().is_empty() {
                app.switcher.borrow_mut().query = words.clone();
                window.invoke_set_switcher_query(words.into());
            }
            refresh_switcher(app, window);
        }
        // ---- profile and agent overlays
        // The chat's "⋯" menu: Esc steps out of a submenu, then closes it.
        "escape" if !window.global::<crate::ChatMenu>().get_open().is_empty() => {
            let menu = window.global::<crate::ChatMenu>();
            if menu.get_submenu().is_empty() || menu.get_submenu() == "history" {
                crate::chat_menu::close(window);
            } else {
                menu.set_submenu(slint::SharedString::new());
            }
        }
        "escape" if crate::profile_view::owns(app) => crate::profile_view::escape(app, window),
        "transit-down" => crate::profile_view::transit_move(window, 1),
        "transit-up" => crate::profile_view::transit_move(window, -1),
        "transit-enter" => crate::profile_view::transit_enter(window),
        "profile-down" | "profile-up" | "profile-next-card" | "profile-previous-card" | "profile-enter" | "profile-left" | "profile-right" => {
            crate::profile_view::key(window, action, None);
        }
        // The selected agent's background work, or every job on Updates.
        "agent-processes" => crate::processes_view::toggle(app, window),
        "orchestrator" => crate::orchestrator_view::open(app, window),
        "loaded-skills" => crate::skills_inspector_view::open(app, window, None),
        "chat-menu" => {
            let menu = window.global::<crate::ChatMenu>();
            if menu.get_open().is_empty() {
                menu.invoke_opened(app.active_id());
            } else {
                crate::chat_menu::close(window);
            }
        }
        "agent-profile" => match app.active_teammate() {
            Some(teammate) => crate::people_view::person::open(app, window, &teammate),
            None => crate::profile_view::open(app, window, &selected),
        },
        // The profile's and overview's Relaunch: the Start dialog, replacing
        // the agent (Main.qml opens it the same way).
        "relaunch-agent" if !selected.is_empty() => {
            let name = app.engine.borrow().chat_name(&selected);
            crate::launch_view::open_start_agent(app, window, &selected, &name);
        }
        "manage-queue" if !selected.is_empty() => crate::agent_dialogs_view::open_queue(app, window, &selected),
        "send-queued" => {
            if !crate::queue_strip::send_first(app) {
                return false;
            }
        }
        // The value editor puts the old value back.
        "escape" if matches!(app.overlay.borrow().as_str(), crate::look::EDITOR | crate::look::CONFIRM) => crate::look::cancel_editor(app, window),
        "escape" if crate::share_view::is_open(app) => crate::share_view::escape(app, window),
        "escape" if !app.overlay.borrow().is_empty() => close_overlay(app, window),
        "escape" if crate::artifact_panel::is_open(window) => crate::artifact_panel::close(app, window),
        "escape" if window.get_zen_active() => {
            crate::search_view::dismiss_jump(app, &app.active_id());
            return super::toggle_zen_reading(app, window, super::ReadingFocus::Transcript);
        }
        "connection" => {
            crate::sync_saved_hosts(&app.engine.borrow(), window);
            open_overlay(app, window, "connection");
            window.invoke_open_connection_page();
        }
        "edit-keymap" => crate::keymap_view::open(app, window),
        "help-keys" => crate::help_view::open(app, window),
        // Escape first dismisses the error banner over the chats.
        "escape" | "dismiss-error" if action == "dismiss-error" || (window.get_surface() == "chats" && !window.get_error().is_empty()) => {
            app.engine.borrow_mut().dismiss_error();
        }
        // Then the layout-conflict bar (another window saved a newer layout).
        "escape" | "dismiss-layout-warning"
            if action == "dismiss-layout-warning" || (window.get_surface() == "chats" && !window.get_save_warning().is_empty()) =>
        {
            app.engine.borrow_mut().with_panes(|p| p.dismiss_workspace_save_warning());
        }
        "keep-layout" => app.engine.borrow_mut().with_panes(|p| p.save_workspace_layout_instead()),
        // Then it leaves the card the keyboard is on (in the chat).
        "escape" if window.get_surface() == "chats" && context(app, window) == "pane" && !app.artifact_cursor.borrow().is_empty() => {
            crate::artifacts_view::leave(app);
            app.focus_transcript();
        }
        // Escape on another surface goes back to the chats.
        "escape" if window.get_surface() != "chats" => {
            window.set_surface("chats".into());
            crate::updates_view::clear_if_hidden(window);
            crate::artifacts_library_view::clear_if_hidden(window);
            crate::intentions_view::clear_if_hidden(window);
            crate::dashboards_view::clear_if_hidden(window);
            crate::org_view::clear_if_hidden(window);
            crate::motion::sync(app, window);
            app.focus_composer();
        }
        "escape" => {
            // Only a plain chat Escape reaches here. Dismiss its jump without
            // stealing Escape from a menu, error banner or other foreground UI.
            crate::search_view::dismiss_jump(app, &app.active_id());
            if context(app, window) == "search" {
                focus_sidebar(app, window);
            } else {
                // From the list or the composer, the conversation keeps the
                // keyboard: arrows and Page keys scroll it.
                crate::explorer_nav::cancel_preview();
                app.focus_transcript();
            }
        }
        "focus-sidebar" => focus_sidebar(app, window),
        "artifact-next" => crate::artifacts_view::step(app, 1),
        "artifact-previous" => crate::artifacts_view::step(app, -1),
        "artifact-discard" => match crate::artifacts_view::selected(app) {
            Some(id) => crate::artifacts_view::discard(app, &id),
            None => return false,
        },
        "open-in-browser" => return crate::artifacts_view::open_in_browser_here(app, window),
        "newer-version" => return crate::people_view::things::show_newer_here(app, window),
        "share-artifact" => return crate::share_view::open_selected(app, window),
        "artifact-expand" => return crate::artifacts_view::expand_selected(app),
        "artifact-open" => match crate::artifacts_view::selected(app) {
            Some(id) => crate::artifacts_view::activate(app, window, &id),
            None => return false,
        },
        "artifact-back" | "artifact-forward" => {
            if !crate::artifacts_view::nudge(app, window, if action == "artifact-back" { -1 } else { 1 }) {
                return false;
            }
        }
        "artifact-stop" => {
            if !crate::artifacts_view::stop(app) {
                return false;
            }
        }
        "focus-pane" => {
            crate::explorer_nav::cancel_preview();
            app.focus_transcript();
        }
        "focus-composer" => {
            crate::explorer_nav::cancel_preview();
            // An artifact has no composer: the chat beside it does.
            let chat = app.engine.borrow().panes().chat_beside_artifact();
            if let Some(chat) = chat {
                app.engine.borrow_mut().with_panes(|p| p.focus_pane(&chat));
                pump_pending(app);
            }
            app.focus_composer();
        }
        "toggle-focus" => {
            if window.get_sidebar_focused() {
                crate::explorer_nav::cancel_preview();
                // A page with calls stands where the chat was.
                if !surface_takes_keyboard(window) {
                    app.focus_transcript();
                }
            } else {
                focus_sidebar(app, window);
            }
        }
        // The next chat in the explorer's order, from anywhere; the
        // keyboard stays where it was.
        "next-agent" | "previous-agent" => {
            crate::explorer_nav::cancel_preview();
            let delta = if action == "next-agent" { 1 } else { -1 };
            let Some(next) = crate::explorer_nav::step_wrapping(window, &app.selected_text(), delta) else {
                return false;
            };
            let (composer, sidebar) = (app.active_report().composer_focused, window.get_sidebar_focused());
            show_chat(app, &next);
            if sidebar {
                window.set_sidebar_cursor(next.as_str().into());
            } else if composer {
                app.focus_composer();
            } else {
                app.focus_transcript();
            }
            return true;
        }
        "agent-next" | "agent-previous" => {
            let delta = if action == "agent-next" { 1 } else { -1 };
            crate::explorer_nav::step(app, window, delta);
            // Pure cursor movement mutates no engine state; debounced live
            // preview pumps once after movement settles.
            return true;
        }
        "toggle-compact" => crate::settings_view::change(app, window, "compact-explorer", 1),
        "toggle-preview" => {
            let on = app.engine.borrow().settings().boolean("explorer/livePreview", false);
            if on {
                crate::explorer_nav::cancel_preview();
            }
            app.engine.borrow_mut().settings_mut().set("explorer/livePreview", !on);
        }
        "agent-open" => {
            crate::explorer_nav::cancel_preview();
            let cursor = window.get_sidebar_cursor().to_string();
            if !cursor.is_empty() {
                show_chat(app, &cursor);
                app.focus_composer();
            }
            return true;
        }
        "agent-search" => window.invoke_focus_search(),
        "workspace-menu" => return window.invoke_toggle_workspace_menu(),
        "attach" => window.invoke_attach(app.active_id()),
        "model-picker" | "composer-menu" => {
            let bridge = window.global::<crate::MentionBridge>();
            if action == "model-picker" {
                bridge.set_model_request(bridge.get_model_request().wrapping_add(1));
            } else {
                bridge.set_context_request(bridge.get_context_request().wrapping_add(1));
            }
        }
        // Sub-agents under the cursor's chat; folding from a sub-agent
        // moves the cursor up to its chat and folds that.
        "fold" | "unfold" => {
            let cursor = window.get_sidebar_cursor().to_string();
            let parent = {
                let engine = app.engine.borrow();
                engine
                    .roster()
                    .find(&cursor)
                    .filter(|a| a.is_helpers_chat())
                    .and_then(|a| engine.roster().find_by_agent_id(engine.roster().listed_parent_id(a)))
                    .map(|p| p.session.clone())
            };
            let own = window.get_chats().iter().any(|c| c.session == cursor.as_str() && c.fold_count > 0);
            if action == "unfold" {
                app.fold(&cursor, Some(true));
            } else if own && app.unfolded.borrow().contains(&cursor) {
                app.fold(&cursor, Some(false));
            } else if let Some(parent) = parent {
                window.set_sidebar_cursor(parent.as_str().into());
                app.fold(&parent, Some(false));
            }
        }
        // The sidebar's views (minimal UI hides their chips and switches).
        "list-all" | "list-unread" | "list-working" | "list-watch" | "list-needs-you" | "list-done" | "list-snoozed" => {
            window.invoke_show_pairs(false);
            window.invoke_show_archive(false);
            window.invoke_choose_scope(action.trim_start_matches("list-").into());
            if !window.get_zen_active() {
                window.set_sidebar_visible(true);
            }
        }
        // Snooze: the explorer's row under the keyboard, else the open chat.
        "snooze-chat" | "snooze-chat-hour" | "snooze-chat-today" | "snooze-chat-morning" | "wake-chat" | "snooze-toggle" => {
            let target = if window.get_sidebar_focused() && !window.get_sidebar_cursor().is_empty() { window.get_sidebar_cursor().to_string() } else { app.selected_text() };
            if target.is_empty() || target.starts_with("pair:") {
                return false;
            }
            let how = match action {
                "snooze-chat-hour" => "hour",
                "snooze-chat-today" => "today",
                "snooze-chat-morning" => "morning",
                "wake-chat" => "wake",
                "snooze-toggle" if crate::triage::snoozed(app, &target) => "wake",
                _ => "message",
            };
            crate::triage::set(app, &target, how);
        }
        "list-rooms" | "list-archive" => {
            if action == "list-rooms" { window.invoke_show_pairs(true) } else { window.invoke_show_archive(true) }
            focus_sidebar(app, window);
        }
        // Settings may be using the sidebar's space. Confirm the choice
        // for Chats without sending focus away from a field being edited.
        "sidebar" if window.get_zen_active() => return true,
        "sidebar" if window.get_surface() == "settings" => {
            let hiding = window.get_sidebar_visible();
            let search = window.get_search_focused();
            let list = window.get_sidebar_focused();
            window.set_sidebar_visible(!hiding);
            if hiding && search {
                window.invoke_focus_settings_search();
            } else if hiding && list {
                window.invoke_focus_settings();
            }
            let note = if hiding {
                // i18n: short confirmation in Settings after the list of chats was hidden with its shortcut
                tr!("Sidebar hidden")
            } else {
                // i18n: short confirmation in Settings after the list of chats was brought back with its shortcut
                tr!("Sidebar shown")
            };
            crate::artifact_panel::show_save_toast(window, &note);
        }
        "sidebar" => {
            // Shown, the explorer takes the keyboard (on the open chat);
            // hidden, the keyboard goes back to the chat.
            let was_in_sidebar = window.get_sidebar_focused() || window.get_search_focused();
            if window.get_sidebar_visible() {
                window.set_sidebar_visible(false);
                if was_in_sidebar {
                    app.focus_transcript();
                }
            } else {
                focus_sidebar(app, window);
            }
        }
        "split-right" | "split-down" => {
            let direction = if action == "split-right" { "vertical" } else { "horizontal" };
            let chat = app.active_chat().as_ref().map_or(Content::Empty, Content::from);
            app.engine.borrow_mut().with_panes(|p| p.split_active(direction, chat));
            layout_changed = true;
        }
        "toggle-split" => {
            if app.engine.borrow_mut().with_panes(|p| p.toggle_split()) {
                layout_changed = true;
            }
        }
        "close-pane" => {
            let (active, is_artifact) = {
                let engine = app.engine.borrow();
                (engine.panes().active_pane_id().to_owned(), engine.panes().active_is_artifact())
            };
            if is_artifact {
                crate::artifact_panel::close(app, window);
            } else {
                app.engine.borrow_mut().with_panes(|p| p.close_pane(&active));
            }
            layout_changed = true;
        }
        "zoom" => {
            app.engine.borrow_mut().with_panes(|p| p.toggle_zoom());
            layout_changed = true;
        }
        "balance" => app.engine.borrow_mut().with_panes(|p| p.equalize()),
        "next-workspace" | "previous-workspace" => {
            let (workspaces, active) = {
                let engine = app.engine.borrow();
                (engine.panes().workspaces(), engine.panes().active_workspace().to_owned())
            };
            let ids: Vec<String> = workspaces.iter().map(|w| clarp_core::json::string(w, "id")).collect();
            if ids.len() > 1 {
                let index = ids.iter().position(|id| *id == active).unwrap_or(0);
                let step = if action == "next-workspace" { 1 } else { ids.len() - 1 };
                let next = ids[(index + step) % ids.len()].clone();
                app.engine.borrow_mut().with_panes(|p| p.switch_workspace(&next));
                layout_changed = true;
            }
        }
        "new-workspace" => {
            new_workspace(app, "");
            return true;
        }
        "close-workspace" => {
            let active = app.engine.borrow().panes().active_workspace().to_owned();
            if app.engine.borrow().panes().workspaces().len() < 2 {
                return false;
            }
            app.engine.borrow_mut().with_panes(|p| p.close_workspace(&active));
            layout_changed = true;
        }
        _ if action.starts_with("move-pane-") => {
            let direction = action.trim_start_matches("move-pane-").to_owned();
            if app.engine.borrow_mut().with_panes(|p| p.move_active(&direction)) {
                layout_changed = true;
            }
        }
        _ if action.starts_with("move-") => {
            let direction = action.trim_start_matches("move-").to_owned();
            app.engine.borrow_mut().with_panes(|p| p.navigate(&direction));
            layout_changed = true;
        }
        "jump-latest" => app.to_latest(),
        "stop-agent" => match app.active_teammate() {
            Some(teammate) => return crate::people_view::menu::stop_agents(app, &teammate),
            None => app.stop_session(&selected),
        },
        "silence" => {
            crate::platform::audio::with(crate::platform::audio::Audio::silence);
        }
        "preview-versions" => {
            if !crate::preview_view::enabled() {
                return false;
            }
            crate::preview_view::open(app, window);
        }
        "update-preview" => return crate::preview_view::update_or_open(app, window),
        "toggle-queue" => {
            let on = crate::queue_strip::shown(&app.engine.borrow());
            crate::queue_strip::set_shown(app, !on);
        }
        "toggle-explanations" => {
            if !app.engine.borrow().tool_explanation_setting() {
                return false;
            }
            toggle_explanations(app);
        }
        "tool-narration" => {
            let enabled = app.engine.borrow().narrator_enabled();
            app.engine.borrow_mut().set_narrator_enabled(!enabled);
        }
        "call-person" | "video-call-person" | "answer-call" | "end-call" | "mute-call" | "call-camera" | "delete-recording" => {
            return crate::call_view::run(app, window, action);
        }
        "talk" => {
            if !app.features.borrow().is_command_allowed(action) {
                return false;
            }
            let teammate = crate::control::composer_chat(app).filter(ChatKey::is_teammate);
            let chat = teammate.as_ref().map_or_else(|| selected.to_string(), |chat| app.name_for(chat));
            let one = !chat.is_empty() && !chat.starts_with("pair:");
            let target = crate::platform::audio::with(|audio| audio.recording().then(|| audio.recording_target())).flatten();
            // The person speaks to a teammate. Whoever ends that sends it.
            let to = app.teammate(target.as_deref().unwrap_or(&chat));
            let may = |to: &ChatKey| match target {
                Some(_) => crate::people_view::may_reach(app, to, Act::Write),
                None => crate::control::may_in(app, to, Act::Decide),
            };
            if to.is_some_and(|to| !may(&to)) {
                return false;
            }
            if target.is_some() || (one && !crate::launch_view::is_instant_open()) {
                let started = crate::platform::audio::with(|audio| {
                    audio.toggle_recording_for_session(&chat);
                    audio.recording()
                });
                if started == Some(true) && target.is_none() {
                    match teammate {
                        Some(chat) => crate::people_view::visited(app, &chat),
                        None => app.engine.borrow_mut().record_interaction(&selected),
                    }
                }
            }
        }
        "mute" => {
            if !app.features.borrow().is_command_allowed(action) {
                return false;
            }
            let muted = app.engine.borrow().muted();
            app.engine.borrow_mut().set_muted(!muted);
        }
        // ---- updates
        "updates" => {
            if !app.features.borrow().is_command_allowed(action) {
                return false;
            }
            crate::updates_view::open(app, window);
        }
        "artifacts" | "artifacts-library" => {
            crate::artifacts_library_view::open(app, window);
        }
        "chat-artifacts" => match app.active_teammate() {
            Some(teammate) => crate::artifact_panel::open_list(app, window, &app.name_for(&teammate)),
            None => crate::artifact_panel::open_list(app, window, &selected),
        },
        "toggle-artifacts" => {
            crate::artifact_panel::toggle(app, window);
        }
        "uploads" => crate::uploads::open(app, window),
        "refresh" if window.get_surface() == "uploads" => crate::uploads::open(app, window),
        "calls" | "oracle" | "meetings" => {
            if !app.features.borrow().is_command_allowed(action) { return false; }
            show_voice_page(window, action);
            if action == "meetings" {
                crate::recordings::wake();
            }
            if action == "meetings" && app.features.borrow().is_command_allowed("recordings") {
                app.engine.borrow_mut().search_recordings(String::new());
            }
            crate::motion::sync(app, window);
        }
        "recordings" => {
            if !app.features.borrow().is_command_allowed(action) { return false; }
            crate::recordings::open(app, window);
        }
        "goals" | "janitors" | "explorer" | "terminal" | "processes" => {
            if !app.features.borrow().is_command_allowed(action) { return false; }
            crate::hubs::open(app, window, action);
        }
        "intentions" => {
            if !app.features.borrow().is_command_allowed(action) {
                return false;
            }
            crate::intentions_view::open(app, window);
        }
        "dashboards" => {
            if !app.features.borrow().is_command_allowed(action) {
                return false;
            }
            crate::dashboards_view::open(app, window);
        }
        "organization" => {
            if !app.features.borrow().is_command_allowed(action) {
                return false;
            }
            crate::org_view::open(app, window);
        }
        "next-attention" => {
            if !app.features.borrow().is_command_allowed(action) {
                return false;
            }
            crate::updates_view::next_attention(app, window);
        }
        "refresh" if window.get_surface() == "updates" => app.engine.borrow_mut().load_updates(),
        "refresh" if window.get_surface() == "artifacts" => app.engine.borrow_mut().load_artifacts_library(),
        "refresh" if window.get_surface() == "intentions" => app.engine.borrow_mut().load_intentions(),
        "refresh" if window.get_surface() == "dashboards" => app.engine.borrow_mut().refresh_active_dashboard(),
        "refresh" if window.get_surface() == "organization" => crate::org_view::refresh_active(window),
        "refresh" => match app.active_teammate() {
            Some(teammate) => app.people.borrow_mut().open(&teammate),
            None => app.engine.borrow_mut().refresh_session(&selected),
        },
        "refresh-agents" => app.engine.borrow_mut().refresh_agents(),
        "tools" => {
            let mode = app.engine.borrow().activity_mode();
            let always = clarp_core::presentation::ALWAYS_VISIBLE;
            app.engine.borrow_mut().set_activity_mode(if mode == always { 0 } else { always });
        }
        _ if action.starts_with("setting:detail:") => {
            if let Ok(level) = action.trim_start_matches("setting:detail:").parse::<i32>() {
                app.engine.borrow_mut().set_narrator_detail_level(level);
            }
        }
        _ if action.starts_with("settingpick:") => {
            if let Some((id, value)) = action.trim_start_matches("settingpick:").split_once(':') {
                crate::settings_view::pick(app, window, id, value);
            }
        }
        // ---- the settings page's search
        "settings-search" if window.get_surface() == "settings" => window.invoke_focus_settings_search(),
        "settings-reset" if window.get_surface() == "settings" => {
            let current = window.get_setting_rows().row_data(window.get_setting_current().max(0) as usize).map(|r| r.id.to_string()).unwrap_or_default();
            if !current.is_empty() {
                crate::settings_view::reset(app, window, &current, false);
            }
        }
        "settings-results" => crate::settings_view::to_results(app, window),
        "settings-search-cancel" => crate::settings_view::cancel_search(app, window),
        _ if action.starts_with("settingrow:") => {
            let rest = action.trim_start_matches("settingrow:");
            if let Some((id, delta)) = rest.rsplit_once(':') {
                crate::settings_view::change(app, window, id, delta.parse().unwrap_or(1));
            }
        }
        _ if action.starts_with("setting:") => apply_setting(app, window, action),
        "settings" => crate::settings_view::open(app, window),
        // Settings → Interface scale, a step at a time.
        "ui-larger" | "ui-smaller" | "ui-reset" => {
            match action {
                "ui-larger" => crate::look::step_setting(app, window, "ui-scale", 1),
                "ui-smaller" => crate::look::step_setting(app, window, "ui-scale", -1),
                _ => crate::catalogue::setting("ui-scale").is_some_and(|scale| scale.reset(app, window)),
            };
        }
        "chats" => {
            window.set_surface("chats".into());
            crate::updates_view::clear_if_hidden(window);
            crate::artifacts_library_view::clear_if_hidden(window);
            crate::intentions_view::clear_if_hidden(window);
            crate::dashboards_view::clear_if_hidden(window);
            crate::org_view::clear_if_hidden(window);
            crate::motion::sync(app, window);
            app.focus_composer();
        }
        _ => return false,
    }
    if matches!(action, "focus-pane" | "focus-composer" | "toggle-focus") {
        pump_pending(app);
    } else {
        pump_now(app);
    }
    if layout_changed {
        app.refresh(&[Change::Panes]);
        if app.engine.borrow().panes().active_is_artifact() {
            window.invoke_focus_artifact_panel();
        } else {
            app.focus_composer();
        }
    }
    true
}

/// A new tab (workspace) named `name` ("Workspace N" when empty), opened.
/// The page of calls, of Oracle or of meetings.
pub(crate) fn show_voice_page(window: &AppWindow, page: &str) {
    window.set_surface(page.into());
    crate::updates_view::clear_if_hidden(window);
    crate::artifacts_library_view::clear_if_hidden(window);
    crate::intentions_view::clear_if_hidden(window);
    crate::dashboards_view::clear_if_hidden(window);
    crate::org_view::clear_if_hidden(window);
}

fn new_workspace(app: &Rc<App>, name: &str) {
    let name = if name.trim().is_empty() {
        // i18n: the name a new workspace tab gets when the user gives none (noun); {} is its number
        tr!("Workspace {}", app.engine.borrow().panes().workspaces().len() + 1)
    } else {
        name.trim().to_owned()
    };
    app.engine.borrow_mut().with_panes(|p| p.create_workspace(&name));
    pump_now(app);
    app.refresh(&[Change::Panes]);
    app.focus_composer()
}

pub(super) fn focus_sidebar(app: &App, window: &AppWindow) {
    if window.get_zen_active() {
        return;
    }
    window.set_sidebar_visible(true);
    let selected = app.engine.borrow().selected_session().to_owned();
    window.set_sidebar_cursor(selected.as_str().into());
    window.invoke_focus_sidebar();
}

// ---- the quick switcher ------------------------------------------------------

