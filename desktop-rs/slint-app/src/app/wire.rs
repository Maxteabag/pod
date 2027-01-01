//! Window and feature-bridge callback wiring (`AppWindow`, `ScrollBook`,
//! `DialogsBridge`, `KeymapBridge`, `ConnectionBridge`, `ReportBridge`,
//! `ProcessesBridge`, and feature views).

use clarp_core::chat_key::Session;
use crate::control::bindings::*;
use std::rc::Rc;

use clarp_engine::Change;
use slint::{ComponentHandle, Model, SharedString};

use crate::view::open_link;
use crate::{
    App, AppWindow, ConnectionBridge, DialogsBridge, KeymapBridge, Motion, ProcessesBridge,
    ReportBridge, ScrollBook, SendChoice, agent_dialogs_view, artifact_panel,
    artifacts_library_view, artifacts_view, block_view, chat_menu, commands, dashboards_view,
    find_view, font_view, form_view, host_down_view, intentions_view, keymap, keymap_view,
    launch_view, link_hints, look, mention_view, motion, orchestrator_view, org_view, panes,
    people_view, platform, playback, processes_view, profile_view, publications_view, quick_summon,
    scroll_journal, select_text, settings_view, skills_inspector_view, stories_view, table_fit,
    triage, updates_view, view, voice_view,
};

use super::events::{defer_wake_one_tick, pump_now, with_window};

/// Wires every window callback, Slint global bridge, and feature view onto `window`.
pub(crate) fn wire_window(state: &Rc<App>, window: &AppWindow) {
    let app = Rc::downgrade(state);
    window.global::<crate::Keys>().on_resolve(move |context, action, _revision| {
        app.upgrade().and_then(|app| {
            crate::keymap::shortcut_label(&context, &action, &commands::overrides(&app))
        }).unwrap_or_default().into()
    });
    look::wire(state, window);
    mention_view::sync_policy_badge(state, window);
    scroll_journal::sync_dashcam_prop();

    wire_sidebar(window);
    wire_workspace_and_composer(window);
    wire_scroll_and_focus(window);
    wire_settings_and_switcher(window);
    wire_bridges(window);
    wire_feature_views(state, window);
}

/// The palette's "Copy brief": who works, waits and needs a look, as text.
pub(crate) fn copy_brief(app: &std::rc::Rc<App>, window: &AppWindow) {
    let text = {
        let engine = app.engine.borrow();
        let brief = clarp_presenter::fleet_brief::Brief::read(engine.roster(), engine.attention_items());
        let stale = engine.roster_freshness().is_stale() || !engine.updates_error().is_empty() || engine.updates_loading();
        brief.copy_text(engine.roster(), &chrono::Local::now().format("%Y-%m-%d %H:%M %Z").to_string(), stale)
    };
    if let Err(error) = platform::clipboard::copy(&text) {
        // i18n: copying a fleet summary to the clipboard failed
        app.engine.borrow_mut().report_error(&clarp_core::tr!("Could not copy the brief. {}", error));
        pump_now(app);
    } else {
        // i18n: short note after Copy brief put the fleet summary on the clipboard
        crate::artifact_panel::show_save_toast(window, &clarp_core::tr!("Brief copied"));
    }
}

/// Goes to the chats from whatever page is open.
pub(crate) fn show_chats(app: &Rc<App>, window: &AppWindow) {
    if launch_view::is_instant_open() {
        launch_view::close_instant(app, window);
    }
    if window.get_surface() != "chats" {
        window.set_surface("chats".into());
        updates_view::clear_if_hidden(window);
        artifacts_library_view::clear_if_hidden(window);
        intentions_view::clear_if_hidden(window);
        dashboards_view::clear_if_hidden(window);
        org_view::clear_if_hidden(window);
    }
}

fn wire_sidebar(window: &AppWindow) {
    window.bind_fold_toggled(|session| with_window(|app, _| app.fold(&session, None)));
    window.bind_done_helpers_toggled(|parent| {
        with_window(|app, _| {
            // A finished-only family has no active-helper chevron.
            // Opening its footer must open the owning branch as well, and
            // finished helpers under a folded chat only need that branch.
            let owner = app.engine.borrow().roster().find_by_agent_id(&parent).map(|a| a.session.clone());
            let hidden = owner.as_deref().is_some_and(|session| {
                app.chats.iter().any(|row| row.session == session && row.folded && row.fold_count > 0)
            });
            if hidden || app.sidebar.borrow_mut().toggle_done_helpers(&parent) {
                if let Some(session) = owner {
                    app.folded_selection.borrow_mut().remove(&session);
                    app.unfolded.borrow_mut().insert(session);
                }
                app.refresh(&[Change::Roster]);
            }
        })
    });
    window.bind_archive_toggled(|open| {
        with_window(|app, _| {
            app.engine.borrow_mut().set_archived_open(open);
            pump_now(app);
        })
    });
    window.bind_archive_more(|| {
        with_window(|app, _| {
            app.engine.borrow_mut().load_more_archived_agents();
            pump_now(app);
        })
    });
    window.bind_restore_agent(|session| {
        with_window(|app, _| {
            app.engine.borrow_mut().set_agent_archived(&session, false);
            pump_now(app);
        })
    });
    window.on_sidebar_row_index(|session, kind| {
        let Some(window) = crate::window() else {
            return -1;
        };
        crate::explorer_nav::row_index(&window, &session, &kind)
    });
    let dwell = Rc::new(slint::Timer::default());
    let hovered = std::cell::RefCell::new(SharedString::new());
    let hover_timer = dwell.clone();
    window.bind_chat_hover(move |session, over| {
        if !over {
            if *hovered.borrow() == session {
                hover_timer.stop();
                *hovered.borrow_mut() = SharedString::new();
            }
            return;
        }
        *hovered.borrow_mut() = session.clone();
        hover_timer.start(slint::TimerMode::SingleShot, std::time::Duration::from_millis(150), move || {
            if let Some(app) = crate::app() {
                app.prefetch(&session);
            }
        });
    });
    window.bind_chat_prefetch(move |session| {
        dwell.stop();
        if let Some(app) = crate::app() {
            app.prefetch(&session);
        }
    });
    window.bind_chat_chosen(|session| {
        crate::explorer_nav::cancel_preview();
        if let Some(app) = crate::app() {
            if let Some(window) = crate::window() {
                show_chats(&app, &window);
            }
            super::events::show_chat(&app, &session);
            if app.engine.borrow().conversation(&session).is_some_and(|chat| !chat.is_empty()) {
                defer_wake_one_tick();
            }
        }
    });
    window.bind_story_opened(|session| {
        with_window(|app, window| stories_view::open_for_session(app, window, &session))
    });
    window.bind_filter_changed(|| {
        if let Some(app) = crate::app() {
            // A search or scope the reader chose shows its own order, even
            // while the list is held.
            let frozen = app.list_frozen.replace(false);
            app.refresh(&[Change::Roster]);
            app.list_frozen.set(frozen);
        }
    });
    // Under the pointer or the keyboard the order holds; once both have
    // left, the list catches up in one update.
    window.bind_list_held(|held| {
        if let Some(app) = crate::app() {
            app.list_frozen.set(held);
            if !held {
                crate::explorer_nav::cancel_preview();
                app.refresh(&[Change::Roster]);
            }
        }
    });
}

fn wire_workspace_and_composer(window: &AppWindow) {
    // The pane learns the sent message's row (its send animation flies to
    // it); "" when nothing was sent or it went to another agent's chat.
    window.bind_send(|pane, text, queue| {
        scroll_journal::input(&pane);
        let Some(app) = crate::app() else {
            return SharedString::new();
        };
        // An `@name` in a teammate's chat is somebody in that conversation,
        // never an agent of a Host.
        if let Some(row) = crate::window().and_then(|window| people_view::send(&app, &window, &pane, &text)) {
            return row;
        }
        let session = app.session_of(&pane);
        let route = if text.contains('@') {
            mention_view::route(&mention_view::candidates(&app.engine.borrow()), &session, &text)
        } else {
            None
        };
        let target = route
            .as_ref()
            .map_or(session.as_str(), |c| c.session.as_str())
            .to_owned();
        let once = crate::window()
            .map(|w| w.global::<SendChoice>().get_once().to_string())
            .unwrap_or_default();
        let mode = clarp_core::send_while_working::Mode::from_wire(&once);
        let dispatch_text = crate::window()
            .map_or_else(|| text.to_string(), |w| mention_view::apply_mode_prefix(&w, &text));
        let sent = app
            .engine
            .borrow_mut()
            .send_composer_with_mode(&session, &Session::new(&target), &dispatch_text, queue, mode);
        let mut row = SharedString::new();
        if sent {
            app.replace_draft(&session, "", None);
            if target != session {
                app.engine.borrow_mut().select(&Session::new(&target));
            } else {
                let unsent = {
                    let engine = app.engine.borrow();
                    engine.conversation(&session).and_then(|c| {
                        c.rows()
                            .iter()
                            .rev()
                            .find(|m| m.pending && m.role == "user")
                            .map(|m| m.id.clone())
                    })
                };
                row = unsent.unwrap_or_default().into();
                #[cfg(feature = "e2e")]
                if crate::e2e::lose_send_row() {
                    row = format!("{row}:not-drawn").into();
                }
                app.scroll_after_send(&pane);
            }
        }
        // Put the new bubble and its own clock in the pane synchronously.
        // Draining a fleet's SSE backlog and rebuilding the sidebar can
        // wait for the next event loop tick. Keep the normal command path
        // for routing, queued messages and failed submissions.
        let preview = row.strip_prefix("u-").is_some_and(|client| {
            app.engine.borrow().feedback_prompt(&session).is_some_and(|(id, _)| id == client)
        });
        if preview && let Some(window) = crate::window() {
            app.refresh_panes(&window, &[Change::Conversation(session.to_string()), Change::Live(session.to_string())]);
            defer_wake_one_tick();
        } else {
            pump_now(&app);
        }
        row
    });
    playback::install(window);
    mention_view::wire(window);
    window.bind_draft_edited(|pane, text| {
        scroll_journal::input(&pane);
        motion::note_typed();
        if let Some(app) = crate::app() {
            app.draft_edited(&pane, &text);
        }
    });
    window.bind_remove_attachment(|pane, id| {
        scroll_journal::input(&pane);
        with_window(|app, window| {
            if !people_view::detach(app, window, &pane, &id) {
                let session = app.session_of(&pane);
                app.engine.borrow_mut().remove_attachment(&session, &id);
                pump_now(app);
            }
        });
    });
    window.bind_attach(|pane| {
        with_window(|app, _| match people_view::with(app, &pane) {
            Some(chat) => view::choose_files(move |files| {
                with_window(|app, window| people_view::attach(app, window, &chat, files));
            }),
            None => view::choose_attachment(app.session_of(&pane).to_string()),
        });
    });
    window.bind_stop(|pane| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            if let Some(teammate) = people_view::with(&app, &pane) {
                people_view::menu::stop_agents(&app, &teammate);
                return;
            }
            let session = app.session_of(&pane);
            if session == *app.engine.borrow().selected_session() {
                commands::run(&app, &window, "stop-agent");
                commands::show_hints(&app, &window);
            } else {
                app.stop_session(&session);
            }
        }
    });
    window.bind_pane_activated(|pane| {
        if let Some(app) = crate::app() {
            let active = app.engine.borrow().panes().active_pane_id().to_owned();
            if active != pane.as_str() {
                app.engine.borrow_mut().with_panes(|p| p.focus_pane(&pane));
                super::events::pump_pending(&app);
            }
        }
    });
    window.bind_copy_message(|pane, id| {
        with_window(|app, _| {
            let text = select_text::message_text(app, &pane, &id);
            match text.map(|text| platform::clipboard::copy(&text)) {
                Some(Ok(())) => {}
                // i18n: error banner: the clipboard did not take the text; {} is the reason
                Some(Err(error)) => app
                    .engine
                    .borrow_mut()
                    // i18n: Desktop clipboard, error on copying a chat message, the value describes the system failure
                    .report_error(&clarp_core::tr!("Could not copy: {}", error)),
                None => eprintln!("clarp-slint: no message {id} to copy"),
            }
        })
    });
    window.bind_select_message(|pane, id| {
        with_window(|app, window| select_text::open_message(app, window, &pane, &id))
    });
    window.bind_silence(|| {
        platform::audio::with(platform::audio::Audio::silence);
    });
    window.bind_cancel_transcription(|pane| {
        with_window(|app, _| {
            let chat = app.pane_name(&pane).unwrap_or_default();
            platform::audio::with(|audio| audio.cancel_transcriptions_for_session(&chat));
        })
    });
    // Cancel beside the recording notice: throw the recording away, but only
    // when it still records for this pane's chat.
    window.bind_cancel_recording(|pane| {
        with_window(|app, _| {
            let chat = app.pane_name(&pane).unwrap_or_default();
            platform::audio::with(|audio| {
                if audio.recording() && audio.recording_target() == chat {
                    audio.cancel_recording();
                }
            });
        })
    });
    window.bind_switch_workspace(|id| {
        if let Some(app) = crate::app() {
            app.engine
                .borrow_mut()
                .with_panes(|p| p.switch_workspace(&id));
            pump_now(&app);
        }
    });
    window.bind_create_workspace(|| {
        if let Some(app) = crate::app() {
            let count = app.engine.borrow().panes().workspaces().len();
            // i18n: name of a new workspace (a set of panes); {} is its number
            let name = clarp_core::tr!("Workspace {}", count + 1);
            app.engine
                .borrow_mut()
                .with_panes(|p| p.create_workspace(&name));
            pump_now(&app);
        }
    });
    window.bind_save_layout_instead(|| {
        with_window(|app, window| {
            commands::run(app, window, "keep-layout");
        })
    });
    window.bind_dismiss_save_warning(|| {
        with_window(|app, window| {
            commands::run(app, window, "dismiss-layout-warning");
        })
    });
    window.bind_resize_split(|id, ratio| {
        scroll_journal::input_all();
        if let Some(app) = crate::app() {
            app.engine
                .borrow_mut()
                .with_panes(|p| p.set_split_ratio(&id, f64::from(ratio)));
            pump_now(&app);
        }
    });
    window.bind_balance(|| {
        if let Some(app) = crate::app() {
            app.engine.borrow_mut().with_panes(|p| p.equalize());
            pump_now(&app);
        }
    });
    window.bind_toggle_muted(|| {
        if let Some(app) = crate::app() {
            let muted = app.engine.borrow().muted();
            app.engine.borrow_mut().set_muted(!muted);
            pump_now(&app);
        }
    });
    window.bind_link_clicked(|url| open_link(&url));
    window.bind_load_older(|pane| {
        with_window(|app, window| {
            if !people_view::load_older(app, window, &pane) {
                let session = app.session_of(&pane);
                app.engine.borrow_mut().load_older(&session);
                pump_now(app);
            }
        });
    });
    window.bind_toggle_activity(|_pane, id, group| {
        if let Some(app) = crate::app() {
            if group.is_empty() {
                let id = id.to_string();
                let mut expanded = app.expanded.borrow_mut();
                if !expanded.remove(&id) {
                    expanded.insert(id);
                }
            } else {
                app.engine.borrow_mut().toggle_group(&group);
            }
            pump_now(&app);
        }
    });
    window.bind_copy_undelivered(|| {
        with_window(|app, _| {
            let words = app.engine.borrow().undelivered().to_owned();
            if words.is_empty() {
                return;
            }
            match crate::platform::clipboard::copy(&words) {
                Ok(()) => app.engine.borrow_mut().dismiss_error(),
                Err(error) => eprintln!("clarp-slint: could not copy: {error}"),
            }
            pump_now(app);
        })
    });
    window.bind_dismiss_error(|| {
        with_window(|app, window| {
            commands::run(app, window, "dismiss-error");
        })
    });
}

fn wire_scroll_and_focus(window: &AppWindow) {
    let book = window.global::<ScrollBook>();
    book.bind_measured(|pane, batch, id, height, width| {
        if let Some(app) = crate::app() {
            app.row_measured(&pane, batch, &id, height, width);
        }
    });
    book.bind_shown(|pane, id, height, width| {
        if let Some(app) = crate::app() {
            app.row_shown(&pane, &id, height, width);
        }
    });
    book.bind_relayout(|pane| {
        scroll_journal::event(&pane, "resize");
        if let Some(app) = crate::app() {
            app.relayout(&pane);
        }
    });
    book.on_row_at(|pane, y| crate::app().map_or(0, |app| app.row_at(&pane, y)));
    book.on_has_prompt(|rows, from| {
        (from as usize..rows.row_count()).any(|index| rows.row_data(index).is_some_and(|row| row.author == "user"))
    });
    window.global::<Motion>().bind_held_changed(motion::on_held_changed);
    book.bind_frame(
        |pane,
         top,
         top_index,
         offset,
         content,
         viewport,
         follow,
         reading,
         rows,
         top_y,
         top_h,
         bottom,
         bottom_y,
         bottom_h| {
            artifacts_view::wake_tracking();
            scroll_journal::view(&pane, offset, content, viewport);
            if !scroll_journal::on() {
                return;
            }
            if reading {
                scroll_journal::event(&pane, "reader");
            }
            let bottom_trailing = crate::app().is_some_and(|app| app.row_trailing(&pane, &bottom));
            let shot = scroll_journal::Shot {
                offset,
                content,
                viewport,
                top: top.into(),
                top_index,
                follow,
                rows,
                top_y,
                top_h,
                bottom: bottom.into(),
                bottom_y,
                bottom_h,
                bottom_trailing,
            };
            scroll_journal::shot(&pane, shot);
        },
    );
    window.bind_scroll_journal(
        |pane, cause, old, new, old_place, new_place, content, viewport, at_end, follow, rows| {
            if cause == "reader" {
                motion::note_scroll();
            }
            if cause == "follow-stop" {
                let pane = pane.to_string();
                slint::Timer::single_shot(std::time::Duration::ZERO, move || {
                    if let Some(app) = crate::app() {
                        app.news_below(&pane);
                    }
                });
            }
            scroll_journal::record(scroll_journal::Move {
                pane: pane.into(),
                cause: cause.into(),
                old,
                new,
                old_place,
                new_place,
                content,
                viewport,
                at_end,
                follow,
                rows,
            });
        },
    );
    window.bind_pane_reported(|pane, follows, at_end, offset, transcript, composer, top| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            let report = panes::Report {
                follows,
                at_end,
                offset,
                transcript_focused: transcript,
                composer_focused: composer,
                top,
            };
            let changed = app.reported(&pane, report);
            if changed && report.reading_the_end() {
                super::events::check_visible_read();
            }
            let cancelled = link_hints::active()
                && link_hints::reported(&window, &pane, offset, &app.active_id());
            if changed || cancelled || !app.artifact_cursor.borrow().is_empty() {
                if !app.artifact_cursor.borrow().is_empty() {
                    artifacts_view::sync_clock(&app);
                }
                commands::show_hints(&app, &window);
            }
        }
    });
    window.bind_focus_moved(|| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            commands::show_hints(&app, &window);
        }
    });
    window.bind_shortcut(|text, control, alt, shift, meta, repeat| {
        if quick_summon::intercept_shortcut(&text, control, alt, shift, meta, repeat) {
            return true;
        }
        commands::shortcut(&text, control, alt, shift, meta, repeat)
    });
    window.bind_key_released(|text, control, alt, shift, meta| {
        commands::key_released(&text, control, alt, shift, meta)
    });
}

fn wire_settings_and_switcher(window: &AppWindow) {
    crate::settings_view::wire_navigation(window);
    crate::modules_view::wire(window);
    crate::pulse_lab_view::wire(window);
    crate::provider_view::wire(window);
    window.bind_setting_changed(|id, delta| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            settings_view::change(&app, &window, &id, delta);
        }
    });
    window.bind_settings_searched(|text| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            settings_view::searched(&app, &window, &text);
        }
    });
    window.bind_settings_scope_chosen(|scope| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            settings_view::scope_chosen(&app, &window, &scope);
            settings_view::remember_page(&app, &window);
        }
    });
    window.bind_settings_category_chosen(|cat| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            if cat == "activity" { crate::control::menu::prime(&app, true); }
            settings_view::category_chosen(&app, &window, &cat);
            settings_view::remember_page(&app, &window);
        }
    });
    window.bind_setting_reset(|id, section| {
        with_window(|app, window| settings_view::reset(app, window, &id, section))
    });
    window.bind_desktop_update_open(|| with_window(|app, window| settings_view::open_desktop_update(app, window)));
    window.global::<crate::NavBridge>().on_pinned_action(|items, action, _| {
        if items.iter().any(|t| t.action == action) { action } else { SharedString::default() }
    });
    window.global::<crate::NavBridge>().bind_edit_activity(|op, id| {
        with_window(|app, window| crate::control::menu::edit(app, window, &op, &id));
    });
    window.bind_surface_chosen(|surface| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window())
            && !commands::run(&app, &window, &surface)
        {
            eprintln!("clarp-slint: the {surface} surface is not available yet");
        }
    });
    window.bind_run_command(|action| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window())
            && !commands::run(&app, &window, &action)
        {
            eprintln!("clarp-slint: {action} is not available yet");
        }
    });
    window.bind_overlay_closed(|| with_window(|app, window| commands::close_overlay(app, window)));
    window.bind_open_switcher(|| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            commands::open_switcher(&app, &window);
        }
    });
    window.bind_switcher_edited(|text| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            let next = text.to_string();
            {
                let mut state = app.switcher.borrow_mut();
                if state.query != next {
                    state.query = next;
                    state.selected.clear();
                }
            }
            commands::refresh_switcher(&app, &window);
        }
    });
    window.bind_switcher_moved(|index| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            commands::switcher_moved(&app, &window, index);
        }
    });
    window.bind_switcher_chosen(|index| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            commands::switcher_chosen(&app, &window, index);
        }
    });
    window.bind_switcher_tab_chosen(|tab| {
        with_window(|app, window| commands::switcher_tab(app, window, tab.max(0) as usize))
    });
    window.bind_switcher_adjusted(|index, delta| {
        with_window(|app, window| commands::switcher_adjusted(app, window, index, delta))
    });
    window.bind_switcher_dismissed(|| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            commands::close_switcher(&app, &window, None);
        }
    });
}

fn wire_bridges(window: &AppWindow) {
    let dialogs = window.global::<DialogsBridge>();
    dialogs.bind_select_copy_all(|| {
        with_window(|app, window| {
            let body = window.global::<DialogsBridge>().get_select_body();
            if let Err(error) = platform::clipboard::copy(&body) {
                // i18n: error banner: the clipboard did not take the text; {} is the reason
                app.engine
                    .borrow_mut()
                    // i18n: Desktop clipboard, error when the clipboard operation fails, the value is diagnostic text
                    .report_error(&clarp_core::tr!("Could not copy: {}", error));
            }
        })
    });

    let km = window.global::<KeymapBridge>();
    km.bind_clicked(|action| with_window(|app, window| keymap_view::clicked(app, window, &action)));
    km.bind_rebind(|action| with_window(|app, window| keymap_view::rebind(app, window, &action)));
    km.bind_context_chosen(|index| {
        with_window(|app, window| keymap_view::choose_context(app, window, index))
    });
    km.bind_filter_edited(|text| {
        with_window(|app, window| keymap_view::set_filter(app, window, &text))
    });
    km.bind_import_profile(|| with_window(|app, _| keymap_view::import_file(app)));
    km.bind_export_profile(|| with_window(|app, _| keymap_view::export_file(app)));
    km.bind_reset(|| {
        with_window(|app, window| {
            commands::keymap_import(app, window, &keymap::export(&keymap::Overrides::new()))
        })
    });

    let conn = window.global::<ConnectionBridge>();
    conn.bind_repair_peer(|original, url, secret, pairing| {
        with_window(|app, _| {
            app.engine
                .borrow_mut()
                .repair_peer(&original, &url, &secret, pairing);
            pump_now(app);
        })
    });
    conn.bind_switch_content(|url| {
        with_window(|app, window| {
            app.engine.borrow_mut().switch_to_host_content(&url);
            commands::close_overlay(app, window);
            pump_now(app);
        })
    });
    conn.bind_connect_host(|url, token| {
        with_window(|app, _| {
            if !app.engine.borrow().connected() && app.engine.borrow().roster().agents().is_empty() {
                app.auto_connection_page.set(true);
            }
            app.engine.borrow_mut().connect_to_server(&url, &token);
            pump_now(app);
        })
    });
    conn.bind_pair_host(|url, code| {
        with_window(|app, _| {
            if !app.engine.borrow().connected() && app.engine.borrow().roster().agents().is_empty() {
                app.auto_connection_page.set(true);
            }
            app.engine.borrow_mut().pair_device(&url, &code);
            pump_now(app);
        })
    });
    conn.bind_forget_host(|| {
        with_window(|app, window| {
            if !window.get_repair_target().is_empty() || window.get_choosing_host() {
                return;
            }
            app.engine.borrow_mut().forget_credential();
            pump_now(app);
        })
    });
    conn.bind_remove_saved_host(|url| {
        with_window(|app, _| {
            app.engine.borrow_mut().forget_saved_host(&url);
            pump_now(app);
        })
    });
    conn.bind_add_managed_host(|domain| {
        with_window(|app, window| {
            org_view::add_managed_host_from_connection(app, window, &domain);
        })
    });

    let report = window.global::<ReportBridge>();
    report.bind_open_link(updates_view::open_report_link);
    report.bind_open_browser(|| {
        with_window(|app, window| {
            artifacts_view::open_in_browser_here(app, window);
        })
    });
    report.bind_image_view_moved(|delta| {
        with_window(|app, window| artifacts_view::image_view_moved(app, window, delta))
    });

    let procs = window.global::<ProcessesBridge>();
    procs.bind_show(|session, x, y| {
        with_window(|app, window| processes_view::open_at(app, window, &session, x, y))
    });
    procs.bind_helper_opened(|session| {
        with_window(|app, window| processes_view::open_helper(app, window, &session))
    });
    procs.bind_job_opened(|id| {
        with_window(|app, window| processes_view::open_output(app, window, &id))
    });
    procs.bind_stop_asked(|kind, id| {
        with_window(|app, window| processes_view::ask_stop_row(app, window, &kind, &id))
    });
    procs.bind_answered(|stop| {
        with_window(|app, window| {
            processes_view::answer(app, window, stop);
            pump_now(app);
        })
    });
}

fn wire_feature_views(state: &Rc<App>, window: &AppWindow) {
    updates_view::wire(window);
    artifacts_library_view::wire(window);
    artifacts_view::bind(window);
    artifact_panel::bind(window);
    block_view::bind(window);
    form_view::bind(window);
    profile_view::wire(window);
    people_view::person::wire(window);
    crate::account_view::wire(window);
    crate::share_view::wire(window);
    publications_view::wire(window);
    intentions_view::wire(window);
    crate::hubs::wire(window);
    crate::uploads::wire(window);
    crate::recordings::wire(window);
    dashboards_view::wire(window);
    crate::native_ui::wire(window);
    org_view::wire(window);
    org_view::know_connections(state);
    org_view::goodbyes::go_on(state);
    chat_menu::wire(window);
    triage::wire(window);
    table_fit::wire(window);
    find_view::wire(window);
    stories_view::wire(window);
    voice_view::wire(window);
    font_view::wire(window);
    orchestrator_view::wire(window);
    host_down_view::wire(window);
    commands::refresh_keys(state, window);
    launch_view::wire(window);
    agent_dialogs_view::wire(window);
    quick_summon::wire(window);
    skills_inspector_view::wire(window);
    crate::edit_history_view::wire(window);
    crate::proactive_audit_view::wire(window);
    crate::handoff_view::wire(window);
}
