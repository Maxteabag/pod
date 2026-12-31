//! Bridge callback wiring for the Agent Profile overlay.

use crate::control::bindings::*;
use std::rc::Rc;

use clarp_presenter::profile::{self as presenter, name_of, text_value};
use serde_json::Value;
use slint::ComponentHandle;

use super::{STATE, close, fill, history_pane, open_at, open_file_url, session};
use crate::{App, AppWindow, ProfileBridge, commands, people_view, pump_now};

fn with_session(act: impl FnOnce(&Rc<App>, &AppWindow, &str)) {
    let session = session();
    if session.is_empty() {
        return;
    }
    if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
        act(&app, &window, &session);
        pump_now(&app);
    }
}

fn detail(app: &App, session: &str, key: &str) -> Value {
    app.engine
        .borrow_mut()
        .agent_details(session)
        .and_then(|d| d.get(key).cloned())
        .unwrap_or(Value::Null)
}

/// Connects the profile's commands.
pub fn wire(window: &AppWindow) {
    let bridge = window.global::<ProfileBridge>();
    bridge.bind_close(|| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            close(&app, &window);
        }
    });
    bridge.bind_open_for_pane(|pane| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            if let Some(teammate) = people_view::with(&app, &pane) {
                return people_view::person::open(&app, &window, &teammate);
            }
            let session = app.session_of(&pane);
            open_at(&app, &window, &session, Some(&pane));
        }
    });
    bridge.bind_open_saved_chats(|| {
        with_session(|app, window, session| {
            if window.get_overlay() != "profile" || window.get_switcher_open()
                || crate::launch_view::is_instant_open() {
                return;
            }
            let Some(pane) = history_pane(app, session) else { return };
            STATE.with(|s| s.borrow_mut().below.clear());
            close(app, window);
            if window.get_surface() != "chats" {
                commands::run(app, window, "chats");
            }
            if history_pane(app, session).as_deref() == Some(pane.as_str()) {
                window.global::<crate::ChatMenu>().invoke_open_history(pane.into());
            }
        });
    });
    bridge.bind_retry(|| {
        with_session(|app, _, session| app.engine.borrow_mut().load_agent_profile(session))
    });
    bridge.bind_open_files(|| {
        with_session(|app, _, session| {
            let url = app.engine.borrow_mut().agent_files_url(session);
            if let Some(url) = url {
                open_file_url(&url);
            }
        });
    });
    bridge.bind_open_terminal(|| {
        with_session(|app, _, session| app.engine.borrow_mut().open_agent_terminal(session))
    });
    bridge.bind_voice(|| {
        with_session(|app, window, session| {
            let name = app.engine.borrow().chat_name(session);
            crate::voice_view::open(app, window, session, &name);
        });
    });
    bridge.bind_queue(|| {
        with_session(|app, window, _| {
            if !commands::run(app, window, "manage-queue") {
                eprintln!("clarp-slint: the queue dialog is not available yet");
            }
        });
    });
    bridge.bind_relaunch(|| {
        with_session(|app, window, session| {
            let name = app.engine.borrow().chat_name(session);
            crate::launch_view::open_start_agent(app, window, session, &name);
        });
    });
    bridge.bind_load_older(|| {
        with_session(|app, _, session| app.engine.borrow_mut().load_prompt_history(session, true))
    });
    bridge.bind_set_model(|index| {
        with_session(|app, _, session| {
            let Some(chosen) = STATE
                .with(|s| s.borrow().model_ids.get(index as usize).cloned()) else { return };
            let Some(agent) = app.engine.borrow_mut().agent_details(session) else { return };
            if agent["model"].as_str() == Some(chosen.as_str()) {
                return;
            }
            let backend = agent["backend"].as_str().unwrap_or_default();
            if app.engine.borrow().uses_tiers(session, backend) {
                app.engine.borrow_mut().set_agent_llm(session, &chosen, "");
                return;
            }
            let options: Vec<String> = app
                .engine
                .borrow()
                .efforts_for_model(backend, &chosen)
                .iter()
                .map(|e| text_value(e, "id"))
                .collect();
            let current = agent["effort"].as_str().unwrap_or_default();
            let effort = presenter::resolve_effort_after_model_switch(&options, current);
            app.engine.borrow_mut().set_agent_llm(session, &chosen, &effort);
        });
    });
    bridge.bind_set_effort(|index| {
        with_session(|app, _, session| {
            let model = detail(app, session, "model")
                .as_str()
                .unwrap_or_default()
                .to_owned();
            let Some(effort) = STATE
                .with(|s| s.borrow().effort_ids.get(index as usize).cloned()) else { return };
            app.engine.borrow_mut().set_agent_llm(session, &model, &effort);
        });
    });
    bridge.bind_open_transit(|| {
        with_session(|app, window, session| {
            app.engine.borrow_mut().open_transit(session);
            fill(app, window, session);
        });
    });
    bridge.bind_pick_transit(|id| {
        with_session(|app, window, session| {
            let step = window.global::<ProfileBridge>().get_transit_step();
            if step == "backends" {
                app.engine.borrow_mut().pick_transit_backend(session, &id);
            } else if step == "models" {
                app.engine.borrow_mut().pick_transit_model(session, &id);
            }
            fill(app, window, session);
        });
    });
    bridge.bind_transit_back(|| {
        with_session(|app, window, session| {
            app.engine.borrow_mut().transit_back(session);
            fill(app, window, session);
        });
    });
    bridge.bind_confirm_transit(|| {
        with_session(|app, window, session| {
            app.engine.borrow_mut().confirm_transit(session);
            fill(app, window, session);
        });
    });
    bridge.bind_set_heartbeat(|on| {
        with_session(|app, _, session| app.engine.borrow_mut().set_agent_heartbeat(session, on))
    });
    bridge.bind_set_push_alerts(|on| {
        with_session(|app, _, session| app.engine.borrow_mut().set_agent_push_muted(session, !on))
    });
    bridge.bind_set_notify_preset(|index| {
        with_session(|app, window, session| {
            let preset = clarp_core::notify_events::Preset::from_index(index.max(0) as usize);
            if preset == clarp_core::notify_events::Preset::Custom {
                window.global::<ProfileBridge>().set_notify_customize(true);
            }
            app.engine
                .borrow_mut()
                .set_agent_notification_preset(session, preset);
        })
    });
    bridge.bind_set_notify_event(|id, index| {
        with_session(|app, _, session| {
            let choice = presenter::notify_event_override(index);
            app.engine
                .borrow_mut()
                .set_agent_notification_event(session, &id, choice);
        })
    });
    bridge.bind_set_agent_messages(|index| {
        with_session(|app, _, session| {
            let choice = crate::chat_menu::COORDINATION
                .get(index.max(0) as usize)
                .map_or("default", |(v, _)| v);
            if app.engine.borrow().chat_coordination_choice(session) != choice {
                app.engine
                    .borrow_mut()
                    .set_chat_coordination(session, choice);
            }
        });
    });
    // Second Thought and Lingering: 0 Follow Settings, 1 On, 2 Off.
    let proactive = |kind: clarp_core::proactive::Kind| {
        move |index: i32| {
            with_session(|app, _, session| {
                use clarp_core::proactive::Choice;
                let choice = Choice::ALL.get(index.max(0) as usize).copied().unwrap_or_default();
                let now = app.engine.borrow().agent_proactive(session).map(|p| kind.choice(&p));
                if now.is_some_and(|now| now != choice) {
                    app.engine.borrow_mut().set_agent_proactive(session, kind, choice);
                }
            });
        }
    };
    bridge.bind_set_second_thought(proactive(clarp_core::proactive::Kind::SecondThought));
    bridge.bind_set_lingering(proactive(clarp_core::proactive::Kind::Lingering));
    bridge.bind_set_chat_view(|index| {
        with_session(|app, _, session| {
            let casual = {
                let engine = app.engine.borrow();
                engine.casual_view_offered(session)
                    || engine.chat_view_menu_value(session) == clarp_core::chat_view::CASUAL
            };
            let value = clarp_core::chat_view::menu_options(casual)
                .get(index.max(0) as usize)
                .map_or("default", |(v, _)| v);
            if app.engine.borrow().chat_view_menu_value(session) != value {
                app.engine.borrow_mut().set_chat_view(session, value);
            }
        });
    });
    bridge.bind_set_tool_activity(|index| {
        with_session(|app, _, session| {
            let value = clarp_core::presentation::CHAT_ACTIVITY_CHOICES
                .get(index.max(0) as usize)
                .map_or("follow", |(v, _)| v);
            crate::chat_menu::set_activity(&mut app.engine.borrow_mut(), session, value);
        });
    });
    bridge.bind_set_mcp(|name, on| {
        with_session(|app, _, session| {
            let current: Vec<String> = detail(app, session, "mcp_servers")
                .as_array()
                .into_iter()
                .flatten()
                .map(name_of)
                .collect();
            let chosen = presenter::toggle_mcp_server(&current, &name, on);
            app.engine.borrow_mut().set_agent_mcp(session, &chosen);
        });
    });
    bridge.bind_set_schedule(|id, on| {
        with_session(|app, _, _| app.engine.borrow_mut().set_schedule_enabled(&id, on))
    });
    bridge.bind_compact(|| {
        with_session(|app, window, session| {
            window.global::<ProfileBridge>().set_confirm("".into());
            app.engine.borrow_mut().compact_session(session);
        });
    });
    bridge.bind_release(|| {
        with_session(|app, window, session| {
            window.global::<ProfileBridge>().set_confirm("".into());
            app.engine.borrow_mut().release_agent(session);
            close(app, window);
        });
    });
}
