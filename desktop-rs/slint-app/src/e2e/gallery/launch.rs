//! Standard New Chat through advanced launch, named start and Rachel's profile.
pub(super) mod choices;
pub(super) mod compact;
pub(super) mod folders;

use super::*;
use crate::{LaunchHub, ProfileBridge, StartAgent, launch_view};
use compact::{focus, settled};
use serde_json::json;
use slint::platform::Key;

const SERVERS: [&str; 3] = [
    "customer-analytics-warehouse-read",
    "customer-analytics-warehouse-write",
    "customer-analytics-warehouse-admin",
];

// Let each surface settle after its last asynchronous dependency arrives.
fn capture(
    out: &str,
    name: &'static str,
    ready: fn(&crate::AppWindow) -> bool,
    next: fn(&crate::AppWindow),
) -> Stage {
    let out = out.to_owned();
    let mut since = None;
    (
        name,
        Box::new(move |_, window, elapsed| {
            if !ready(window) {
                since = None;
                return false;
            }
            if elapsed - *since.get_or_insert(elapsed) < Duration::from_millis(300) {
                return false;
            }
            shot(&out, name);
            next(window);
            true
        }),
    )
}

fn fixture(stages: &mut Vec<Stage>) {
    stages.push(("launch fixture", Box::new(|app, _, _| {
        let catalog = json!({"providers": {
            "claude": {"label":"Claude", "available":true, "sort_index":1, "models":[
                {"id":"opus", "label":"Claude Opus 4.6", "default":true, "supported_efforts":["low","medium","high"]},
                {"id":"sonnet", "label":"Claude Sonnet 4.6", "supported_efforts":["medium","high"]}]},
            "codex": {"label":"Codex", "available":true, "sort_index":2, "models":[
                {"id":"gpt-5.5", "label":"GPT-5.5", "default":true, "supported_efforts":["low","medium","high"]},
                {"id":"gpt-5.5-mini", "label":"GPT-5.5 mini"}]},
            "agy-acp": {"label":"Antigravity ACP", "available":false, "sort_index":3,
                "unavailable_reason":"signed_out", "models":[]}
        }});
        let contacts = json!({"available_mcp_servers": SERVERS.map(|name| json!({"name":name})), "personas":[
            {"id":"a", "name":"Alexandra Lindström", "personality":"Accessibility and keyboard navigation across desktop workspaces"},
            {"id":"j", "name":"Jonas", "personality":"Release engineering"},
            {"id":"m", "name":"Mira", "personality":"Research and synthesis"},
            {"id":"s", "name":"Samira", "personality":"Design systems"}
        ]});
        let agent = json!({"session":"rachel", "set":{
            "cwd":"/home/rachel/Projects/customer-experience/desktop-workspace",
            "model":"opus", "effort":"high", "context_tokens":136420, "context_window":200000,
            "schedules":[{"schedule_id":"weekly", "name":"Weekly release readiness review", "enabled":true}]
        }});
        for (path, body) in [
            ("/__control/catalog", catalog), ("/__control/personas", contacts),
            ("/__control/agent", agent), ("/__control/transit", json!({"on":true})),
        ] {
            check(control(path, &body).is_ok(), path);
        }
        app.engine.borrow_mut().reconnect();
        crate::pump();
        true
    })));
    stages.push((
        "launch catalog and contacts",
        Box::new(|app, window, _| {
            let engine = app.engine.borrow();
            if engine.connection_state() != "live"
                || !engine.model_catalog_loaded()
                || !engine.transit_offered("rachel")
                || engine.matching_contacts("").len() < 4
                || engine
                    .roster()
                    .find("rachel")
                    .is_none_or(|a| a.model != "opus")
            {
                return false;
            }
            drop(engine);
            window.invoke_run_command("new".into());
            true
        }),
    ));
}

fn check_transcript(w: &crate::AppWindow, visible: bool) {
    use i_slint_core::{item_tree::ItemRc, window::WindowInner};
    let root = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let pane = view();
    let chat = chrome_layout_checks::descendant(&root, &format!("chat:{}", pane.id));
    check(
        pane.messages.row_count() > 0 && chat.is_some_and(|c| c.is_visible() == visible),
        &format!("previous conversation stays mounted with visibility {visible}"),
    );
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    fixture(stages);
    stages.push(capture(
        out,
        "launch-01-new-chat",
        |w| {
            let hub = w.global::<LaunchHub>();
            w.get_surface() == "chats"
                && w.get_overlay().is_empty()
                && hub.get_instant_open()
                && !hub.get_instant_backend_label().is_empty()
        },
        |w| {
            check_transcript(w, false);
            check(
                native_ui_checks::click("instant-persona-pill"),
                "open the persona chooser",
            )
        },
    ));
    stages.push(capture(
        out,
        "launch-personas",
        |w| w.global::<LaunchHub>().get_instant_personas().row_count() >= 4 && dropdown_open(w),
        |_| headless::click(120., 640.),
    ));
    stages.push((
        "open advanced options",
        Box::new(|_, w, elapsed| {
            if dropdown_open(w) || elapsed < Duration::from_millis(200) {
                return false;
            }
            w.global::<LaunchHub>().invoke_open_advanced_launch();
            true
        }),
    ));

    stages.push((
        "edit launch choices",
        Box::new(|_, w, _| {
            let hub = w.global::<LaunchHub>();
            if w.get_overlay() != "new-session"
                || !hub.get_connected()
                || hub.get_rows().row_count() < 4
            {
                return false;
            }
            hub.invoke_choose_provider(1);
            hub.invoke_toggle_edit_model();
            hub.invoke_model_chosen(1);
            hub.invoke_effort_chosen(3);
            true
        }),
    ));
    stages.push(capture(
        out,
        "launch-02-hub",
        |w| {
            let hub = w.global::<LaunchHub>();
            w.get_overlay() == "new-session"
                && hub.get_editing_model()
                && !hub.get_instant_open()
                && hub.get_provider_index() == 1
                && hub.get_model_index() == 1
                && hub.get_effort_index() == 3
        },
        |w| {
            // The driver finds accessible list items by name, including contact cards.
            let card = explorer_row("Alexandra Lindström");
            let size = w.window().size().to_logical(w.window().scale_factor());
            check(
                card.is_some_and(|(x, y, width, height)| {
                    width > 0.0
                        && height > 0.0
                        && x >= 0.0
                        && y >= 0.0
                        && x + width <= size.width
                        && y + height <= size.height
                }),
                &format!("first contact fits inside the window: {card:?}"),
            );
            open_effort(w);
        },
    ));
    stages.push(capture(out, "launch-effort", dropdown_open, |_| {
        headless::press(Key::UpArrow);
    }));
    stages.push(settled("commit the previewed effort", |w| {
        let hub = w.global::<LaunchHub>();
        check(
            dropdown_open(w) && hub.get_current() == 0 && hub.get_effort_index() == 3,
            "preview leaves the contact and effort unchanged",
        );
        headless::press(Key::Return);
    }));
    stages.push(settled("confirm the current model", |w| {
        let hub = w.global::<LaunchHub>();
        check(
            !dropdown_open(w)
                && w.get_overlay() == "new-session"
                && hub.get_effort_index() == 2
                && hub.get_current() == 0
                && requests("POST", "/agents").is_empty(),
            "Return commits Medium without starting a chat",
        );
        // i18n: New chat, reasoning effort selector label
        focus(w, &clarp_core::tr!("Effort"));
        hub.invoke_model_chosen(hub.get_model_index());
        check(
            hub.get_effort_index() == 2,
            "confirming the same model keeps Medium",
        );
        open_effort(w);
    }));
    stages.push(settled("replace an option during preview", |w| {
        let hub = w.global::<LaunchHub>();
        check(dropdown_open(w), "effort reopens");
        if dropdown_open(w) {
            headless::press(Key::UpArrow);
            // A catalog refresh can replace the row between movement and Return.
            let labels = hub.get_effort_labels();
            check(
                labels.row_count() == 4,
                "the old and new choices share a valid row",
            );
            if labels.row_count() > 1 {
                labels.set_row_data(1, "Replacement".into());
                headless::press(Key::Return);
            }
        }
    }));
    stages.push(settled("discard the replaced option", |w| {
        let hub = w.global::<LaunchHub>();
        check(
            hub.get_effort_index() == 2 && requests("POST", "/agents").is_empty(),
            "Return cannot choose a replacement label at a stale index",
        );
        if dropdown_open(w) {
            headless::press(Key::Escape);
        }
    }));
    stages.push(settled("return to Effort", |w| {
        // i18n: New chat, reasoning effort selector label
        focus(w, &clarp_core::tr!("Effort"));
        check(
            !dropdown_open(w) && w.get_overlay() == "new-session",
            "Escape closes only the selector",
        );
        w.global::<LaunchHub>().invoke_cancel();
    }));

    stages.push((
        "named start choices",
        Box::new(|_, w, _| {
            if !w.get_overlay().is_empty() {
                return false;
            }
            check_transcript(w, true);
            launch_view::open_start_agent(&app_now(), w, "", "Louisa Berg");
            let start = w.global::<StartAgent>();
            start.invoke_backend_chosen(0);
            start.invoke_model_chosen(1);
            start.invoke_effort_chosen(3);
            true
        }),
    ));
    stages.push(capture(
        out,
        "launch-03-start-agent",
        |w| {
            let start = w.global::<StartAgent>();
            w.get_overlay() == "start-agent"
                && start.get_can_start()
                && !start.get_relaunch()
                && start.get_favorites().row_count() > 0
                && start.get_suggestions().row_count() > 0
                && start.get_backend_index() == 0
                && start.get_model_index() == 1
                && start.get_effort_index() == 3
        },
        |w| {
            let start = w.global::<StartAgent>();
            start.invoke_backend_chosen(start.get_backend_index());
            start.invoke_model_chosen(start.get_model_index());
            check(
                start.get_model_index() == 1 && start.get_effort_index() == 3,
                "reconfirming Backend and Model keeps the Start selections",
            );
            check_servers(w, 0..SERVERS.len());
            // From Name through Workspace, Backend, Effort and Model to
            // the second server, including a row below the first.
            for _ in 0..6 {
                headless::press(Key::Tab);
            }
        },
    ));
    let mut restore = None;
    stages.push((
        "shrink the form with keyboard focus on the second server",
        Box::new(move |_, w, t| {
            if t < Duration::from_millis(350) {
                return false;
            }
            if let Some((original, resized)) = restore {
                if t - resized < Duration::from_millis(350) {
                    return false;
                }
                focus(w, SERVERS[1]);
                check_servers(w, 1..2);
                w.window().set_size(original);
                return true;
            }
            focus(w, SERVERS[1]);
            restore = Some((w.window().size(), t));
            w.window().set_size(slint::LogicalSize::new(390., 280.));
            false
        }),
    ));
    stages.push(settled("toggle the second server", |w| {
        focus(w, SERVERS[1]);
        headless::press(" ");
    }));
    stages.push(settled("verify the selected server", |w| {
        focus(w, SERVERS[1]);
        let enabled: Vec<_> = w
            .global::<StartAgent>()
            .get_mcp_servers()
            .iter()
            .filter(|s| s.on)
            .map(|s| s.name.to_string())
            .collect();
        check(
            enabled == [SERVERS[1]] && requests("POST", "/agents").is_empty(),
            &format!("Space enables only the chosen MCP server: {enabled:?}"),
        );
        headless::press(" ");
    }));
    stages.push(settled("toggle again and advance", |w| {
        check(
            w.global::<StartAgent>()
                .get_mcp_servers()
                .iter()
                .all(|s| !s.on),
            "a second Space clears the same server",
        );
        headless::press(Key::Tab);
    }));
    stages.push(settled("reach the third server", |w| {
        focus(w, SERVERS[2]);
        w.global::<StartAgent>().invoke_cancel();
    }));

    stages.push((
        "open active profile",
        Box::new(|app, w, _| {
            if !w.get_overlay().is_empty() || app.engine.borrow().selected_session() != "rachel" {
                return false;
            }
            w.global::<ProfileBridge>()
                .invoke_open_for_pane(app_now().active_id());
            true
        }),
    ));
    stages.push(capture(
        out,
        "launch-04-profile",
        |w| {
            let info = w.global::<ProfileBridge>().get_info();
            w.get_overlay() == "profile"
                && info.session == "rachel"
                && info.backend_enabled
                && !info.plan_loading
                && !info.prompts_loading
                && info.portrait.size().width > 0
        },
        |w| w.global::<ProfileBridge>().invoke_open_transit(),
    ));
    stages.push(capture(
        out,
        "launch-05-backends",
        |w| {
            let profile = w.global::<ProfileBridge>();
            w.get_overlay() == "profile"
                && profile.get_transit_step() == "backends"
                && !profile.get_transit_loading()
                && profile.get_transit_choices().row_count() >= 2
        },
        |w| {
            let choices = w.global::<ProfileBridge>().get_transit_choices();
            check(
                choices.iter().any(|c| c.current)
                    && choices.iter().any(|c| !c.current && c.enabled),
                "backend picker shows the current provider and an available destination",
            );
        },
    ));
}

fn check_servers(w: &crate::AppWindow, indices: std::ops::Range<usize>) {
    use i_slint_core::{item_tree::ItemRc, window::WindowInner};
    let root = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let mut prior = Vec::new();
    for index in indices {
        let name = SERVERS[index];
        let id = format!("start-server:{index}");
        let Some(button) = chrome_layout_checks::descendant(&root, &id) else {
            check(false, &format!("missing {name}"));
            continue;
        };
        let bounds = row_overlap_checks::rect(&button);
        let label = errorbar::label_bounds(&button, name);
        check(
            label.is_some_and(|text| {
                text.0 - bounds.0 >= 29.5 && bounds.0 + bounds.2 - text.0 - text.2 >= 7.5
            }),
            &format!("full MCP name {name} {label:?} in {bounds:?}"),
        );
        check(
            prior
                .iter()
                .all(|a: &Rect| a.0 + a.2 + 5.5 <= bounds.0 || a.1 + a.3 + 5.5 <= bounds.1),
            "server choices have separate targets",
        );
        prior.push(bounds);
    }
}

fn open_effort(w: &crate::AppWindow) {
    use i_slint_backend_testing::ElementQuery;
    // i18n: New chat, reasoning effort selector label
    let effort = clarp_core::tr!("Effort");
    let selector = ElementQuery::from_root(w)
        .match_predicate(move |e| {
            e.accessible_label().as_deref() == Some(effort.as_str())
                && e.accessible_value().is_some_and(|v| !v.is_empty())
                && e.size().width > 0.
        })
        .find_first();
    if let Some(field) = selector {
        let (x, y, width, height) = rect(&field);
        headless::click(x + width / 2., y + height / 2.);
    } else {
        check(false, "Effort dropdown missing");
    }
}
