//! slint-app/tests/check.sh tiers. Real software-rendered controls, synthetic
//! loopback Host. Only its snapshot can confirm that a selection took effect.
use clarp_core::chat_key::Session;
use std::time::Duration;

use super::{
    Stage, app_now, check, check_window_size_free, control, element, headless, posts, press,
    report, run_stages, shot, view,
};
use crate::e2e::{Rect, within};
use crate::{LaunchHub, MentionBridge, ProfileBridge};
use serde_json::json;
use slint::{ComponentHandle, Model, platform::Key};

const LAST_PERSONAL: usize = 24;

fn pill() -> String {
    format!("composer-model:{}", app_now().active_id())
}

fn label(id: &str) -> String {
    element(id)
        .and_then(|e| e.accessible_label())
        .map(|v| v.to_string())
        .unwrap_or_default()
}

fn check_chat(expected: &str) {
    let pane = view();
    check(
        pane.model == expected
            && pane.tiered
            && pane.backend.is_empty()
            && pane.effort.is_empty()
            && pane.default_effort.is_empty(),
        &format!("pane projects only {expected}"),
    );
    let header = label(&format!("pane-subtitle:{}", app_now().active_id()));
    check(
        header.is_empty(),
        &format!("the tier stays in the model picker and out of the availability line: {header:?}"),
    );
    let row = label("row-tier:rachel");
    check(
        row == expected,
        &format!("session row shows the tier: {row:?}"),
    );
    let composer = label(&pill());
    check(
        composer == expected,
        &format!("composer pill shows only the tier: {composer:?}"),
    );
}

fn sent(count: usize, model: &str, effort: &str) -> bool {
    let calls = posts("/agent-llm");
    if calls.len() < count {
        return false;
    }
    check(
        calls.len() == count
            && calls[count - 1]["body"]
                == json!({"session":"rachel","model":model,"effort":effort}),
        &format!("request {count} carries the profile id {model} and effort {effort:?} once"),
    );
    true
}

// Popup coordinates are local to its own tree. Include clipped rows so
// we can also distinguish a hidden keyboard target from a missing row.
fn model_bounds(window: &crate::AppWindow, index: usize) -> Option<(Rect, Rect)> {
    use i_slint_core::{
        accessibility::AccessibleStringProperty as Property,
        item_tree::{ItemRc, ParentItemTraversalMode},
        items::Flickable,
        window::WindowInner,
    };
    use std::ops::ControlFlow;

    let target = format!("composer-model-choice:{index}");
    let row = WindowInner::from_pub(window.window()).active_popups().iter().find_map(|popup| {
        ItemRc::new_root(popup.component.clone()).visit_descendants(|item| {
            if item.accessible_string_property(Property::Id)
                .is_some_and(|id| id == target.as_str())
            {
                ControlFlow::Break(item.clone())
            } else {
                ControlFlow::Continue(())
            }
        })
    })?;
    let bounds = |item: &ItemRc| {
        let g = item.geometry();
        let p = item.map_to_native_window(g.origin);
        (p.x, p.y, g.size.width, g.size.height)
    };
    let rect = bounds(&row);
    let clip = std::iter::successors(Some(row), |item| {
        item.parent_item(ParentItemTraversalMode::StopAtPopups)
    })
    .find(|item| item.downcast::<Flickable>().is_some())?;
    Some((rect, bounds(&clip)))
}

fn click_nordlys(window: &crate::AppWindow) {
    let Some(((x, y, width, height), _)) = model_bounds(window, 1)
        .filter(|(r, clip)| r.2 > 1. && r.3 > 1. && within(r, clip))
    else {
        check(false, "Nordlys is visible in the active popup");
        return;
    };
    headless::click(x + width / 2., y + height / 2.);
}

fn open_checked() -> Stage {
    ("reopen after High", Box::new(|app, window, _| {
        check(
            element("model-picker").is_none() && window.get_overlay().is_empty()
                && report().composer_focused && app.active_draft().is_empty(),
            "picker closed and returned focus to the empty composer",
        );
        check(press(&pill()), "reopen the checked model");
        true
    }))
}

fn reselect(when: &'static str, key: Option<slint::SharedString>) -> Stage {
    (when, Box::new(move |app, window, elapsed| {
        if elapsed < Duration::from_millis(250) {
            return false;
        }
        let bridge = window.global::<MentionBridge>();
        check(
            bridge.get_model_index() == 1 && bridge.get_effort_index() == 2
                && element("composer-model-choice:1")
                    .and_then(|item| item.accessible_item_selected()) == Some(true),
            &format!("{when} starts on checked Nordlys with High"),
        );
        if let Some(key) = &key {
            headless::press(key.clone());
        } else {
            click_nordlys(window);
        }
        // A unique unrelated field proves the roster advanced past this
        // action without the fixture supplying either model or effort.
        let marker = json!({"session":"rachel","set":{"status_text":format!("Gateway · {when}")}});
        check(control("/__control/agent", &marker).is_ok(), "mark the next snapshot");
        app.engine.borrow_mut().refresh_agents();
        crate::pump();
        true
    }))
}

fn refreshed(when: &'static str) -> Stage {
    (when, Box::new(move |app, window, _| {
        let engine = app.engine.borrow();
        let Some(agent) = engine.roster().find("rachel") else { return false };
        if agent.status_text != format!("Gateway · {when}") {
            return false;
        }
        let calls = posts("/agent-llm");
        check(
            agent.model == "research" && agent.effort == "high" && calls.len() == 2
                && element("model-picker").is_none() && window.get_overlay().is_empty()
                && report().composer_focused && app.active_draft().is_empty()
                && posts("/send").is_empty(),
            &format!("{when} closes without writes and keeps High after refresh: {calls:?}"),
        );
        true
    }))
}

fn personal_then(when: &'static str, key: impl Into<slint::SharedString>) -> Stage {
    let key: slint::SharedString = key.into();
    (when, Box::new(move |app, window, elapsed| {
        if elapsed < Duration::from_millis(100) {
            return false;
        }
        let picker = window.global::<MentionBridge>();
        check(
            element("model-picker").is_some() && window.get_overlay().is_empty()
                && !picker.get_managed_mode() && !picker.get_can_switch_backend()
                && picker.get_model_index() == -1
                && label("composer-model-choice:0") == "Default"
                && element("composer-model-choice:0")
                    .and_then(|item| item.accessible_item_selected()) == Some(false)
                && app.engine.borrow().roster().find("mike")
                    .is_some_and(|a| a.model == "private-id")
                && app.active_draft().is_empty() && posts("/agent-llm").len() == 4,
            &format!("{when} keeps Mike's uncatalogued model without activating Default"),
        );
        headless::press(key.clone());
        true
    }))
}

// Check the effect of each key on the next event-loop turn. Even with no
// tiers, the profile action is present and must wait for explicit navigation.
fn unselected_then(
    when: &'static str,
    choices: usize,
    mike_writes: usize,
    key: impl Into<slint::SharedString>,
) -> Stage {
    let key: slint::SharedString = key.into();
    (when, Box::new(move |app, window, _| {
        let bridge = window.global::<MentionBridge>();
        let open = element("model-picker").is_some() && window.get_overlay().is_empty();
        check(
            open && element("composer-agent-profile").is_some()
                && view().session == "mike"
                && bridge.get_managed_mode()
                && bridge.get_model_labels().row_count() == choices
                && bridge.get_model_index() == -1
                && bridge.get_effort_labels().row_count() == 0
                && (0..choices).all(|i| {
                    element(&format!("composer-model-choice:{i}"))
                        .and_then(|item| item.accessible_item_selected()) == Some(false)
                }),
            &format!("{when} leaves Mike's picker open without a selected tier or profile"),
        );
        let calls = posts("/agent-llm");
        check(
            calls.len() == 3 + mike_writes
                && calls.iter().filter(|c| c["body"]["session"] == "mike").count() == mike_writes
                && app.active_draft().is_empty(),
            &format!("{when} leaves the draft alone and keeps Mike at {mike_writes} writes"),
        );
        if open {
            headless::press(key.clone());
        }
        true
    }))
}

pub(super) fn run(out: String) {
    let (initial, choices, enabled, profile) = (out.clone(), out.clone(), out.clone(), out.clone());
    let stages: Vec<Stage> = vec![
        (
            "managed chat",
            Box::new(move |app, window, elapsed| {
                if !app.engine.borrow().model_catalog_loaded()
                    || view().session != "rachel"
                    || elapsed < Duration::from_millis(500)
                {
                    return false;
                }
                check_window_size_free(window, "managed chat");
                check_chat("Atelier bleu");
                check(
                    // i18n: Chats, expected fallback tier name when a selected tier was retired.
                    label("row-tier:mike") == clarp_core::tr!("Tier").as_str(),
                    "legacy unknown tier has a neutral localized label",
                );
                let retired = window.get_chats().iter().find(|chat| chat.session == "mike");
                check(
                    retired.is_some_and(|chat| chat.preview == "Working"),
                    "session row retains status without legacy service or raw model metadata",
                );
                shot(&initial, "tiers-01-chat");
                check(press(&pill()), "open the rendered composer tier picker");
                true
            }),
        ),
        (
            "tier choices",
            Box::new(move |_, window, elapsed| {
                if elapsed < Duration::from_millis(250) {
                    return false;
                }
                let bridge = window.global::<MentionBridge>();
                let labels: Vec<_> = bridge
                    .get_model_labels()
                    .iter()
                    .map(|s| s.to_string())
                    .collect();
                check(
                    bridge.get_managed_mode()
                        && !bridge.get_can_switch_backend()
                        && bridge.get_backend_labels().row_count() == 0,
                    "no service controls",
                );
                check(
                    labels == ["Atelier", "Nordlys", "Côte sud"] && bridge.get_model_index() == 0,
                    &format!("arbitrary tier labels with no raw ids or descriptions: {labels:?}"),
                );
                check(
                    bridge.get_effort_labels().row_count() == 0,
                    "no effort without explicit support",
                );
                shot(&choices, "tiers-02-picker");
                click_nordlys(window);
                true
            }),
        ),
        (
            "tier confirmed",
            Box::new(|_, _, _| {
                if view().model != "Nordlys" || !sent(1, "research", "") {
                    return false;
                }
                check_chat("Nordlys");
                check(press(&pill()), "reopen the picker for this tier");
                true
            }),
        ),
        (
            "reasoning efforts",
            Box::new(move |_, window, elapsed| {
                if elapsed < Duration::from_millis(250) {
                    return false;
                }
                let bridge = window.global::<MentionBridge>();
                check(
                    bridge.get_effort_labels().row_count() == 3 && bridge.get_effort_index() == 1,
                    "enabled tier starts with medium selected",
                );
                shot(&enabled, "tiers-03-effort");
                check(press("composer-effort-choice:2"), "select high effort");
                true
            }),
        ),
        (
            "effort confirmed",
            Box::new(|app, _, _| {
                if !app
                    .engine
                    .borrow()
                    .roster()
                    .find("rachel")
                    .is_some_and(|a| a.effort == "high")
                    || !sent(2, "research", "high")
                {
                    return false;
                }
                check_chat("Nordlys");
                headless::press(Key::Escape);
                true
            }),
        ),
        open_checked(),
        reselect("Pointer reselect", None),
        refreshed("Pointer reselect"),
        open_checked(),
        reselect("Return reselect", Some(Key::Return.into())),
        refreshed("Return reselect"),
        open_checked(),
        reselect("Space reselect", Some(" ".into())),
        refreshed("Space reselect"),
        (
            "open profile",
            Box::new(|_, window, _| {
                window
                    .global::<ProfileBridge>()
                    .invoke_open_for_pane(app_now().active_id());
                true
            }),
        ),
        (
            "tier profile",
            Box::new(move |_, window, elapsed| {
                let profile_bridge = window.global::<ProfileBridge>();
                if window.get_overlay() != "profile" || elapsed < Duration::from_millis(500) {
                    return false;
                }
                let info = profile_bridge.get_info();
                check(
                    info.tiered && !info.backend_shown && info.backend.is_empty(),
                    "profile omits backend controls",
                );
                check(
                    info.model_index == 1
                        && info.effort_index == 2
                        && profile_bridge.get_models().row_count() == 3,
                    "profile follows the live tier and effort",
                );
                check(
                    profile_bridge.get_choice_provider() == "gateway"
                        && profile_bridge.get_choice_model() == "research"
                        && profile_bridge.get_model_ids().row_data(1).as_deref() == Some("research")
                        && profile_bridge.get_effort_ids().row_data(2).as_deref() == Some("high"),
                    "managed previews retain the hidden provider and tier IDs",
                );
                profile_bridge.invoke_set_model(1);
                crate::profile_view::key(window, "profile-section", Some(8));
                crate::profile_view::key(window, "profile-down", None);
                true
            }),
        ),
        (
            "profile tier keyboard selection",
            Box::new(move |_, window, elapsed| {
                if elapsed < Duration::from_millis(350) {
                    return false;
                }
                let profile_bridge = window.global::<ProfileBridge>();
                check(
                    profile_bridge.get_info().effort_index == 2 && posts("/agent-llm").len() == 2,
                    "reselecting Nordlys in the profile also preserves High without writing",
                );
                check(profile_bridge.get_cursor() == "effort", "enabled effort is keyboard reachable");
                shot(&profile, "tiers-04-profile");
                crate::profile_view::key(window, "profile-section", Some(8));
                crate::profile_view::key(window, "profile-right", None);
                true
            }),
        ),
        (
            "effort removed",
            Box::new(|app, window, _| {
                let profile = window.global::<ProfileBridge>();
                let confirmed = app.engine.borrow().roster().find("rachel")
                    .is_some_and(|agent| agent.model == "quiet");
                if !confirmed || profile.get_info().model_index != 2 || !sent(3, "quiet", "") {
                    return false;
                }
                check(
                    profile.get_efforts().row_count() == 0,
                    "unsupported tier removes stale effort",
                );
                crate::profile_view::key(window, "profile-section", Some(8));
                crate::profile_view::key(window, "profile-down", None);
                check(profile.get_cursor() == "heartbeat", "keyboard skips unsupported effort");
                profile.invoke_close();
                true
            }),
        ),
        (
            "updated chat",
            Box::new(move |_, window, elapsed| {
                if !window.get_overlay().is_empty()
                    || view().model != "Côte sud"
                    || elapsed < Duration::from_millis(300)
                {
                    return false;
                }
                check_chat("Côte sud");
                check_window_size_free(window, "after changing tier in the profile");
                shot(&out, "tiers-05-updated");
                crate::launch_view::open_instant(&app_now(), window);
                true
            }),
        ),
        (
            "new chat defaults",
            Box::new(|_, window, _| {
                let hub = window.global::<LaunchHub>();
                if !hub.get_instant_open() {
                    return false;
                }
                check(
                    hub.get_instant_tiered()
                        && hub.get_instant_model_label() == "Atelier"
                        && hub.get_instant_backend_label() == "Atelier",
                    "new chat uses the default tier label",
                );
                let picker = window.global::<MentionBridge>();
                let id = app_now().active_id();
                picker.invoke_open_model_popover(id.clone());
                picker.invoke_pick_model(id.clone(), 1);
                check(picker.get_effort_index() == 1, "new chat enabled tier uses medium effort");
                picker.invoke_pick_effort(id.clone(), 2);
                check(hub.get_instant_model_label() == "Nordlys",
                    "effort stays out of the new chat pill");
                picker.invoke_pick_model(id.clone(), 1);
                check(picker.get_effort_index() == 2, "new chat reselect preserves High");
                picker.invoke_pick_model(id.clone(), 2);
                check(hub.get_instant_model_label() == "Côte sud" && picker.get_effort_labels().row_count() == 0,
                    "new chat tier switch clears unsupported effort");
                check(posts("/agent-llm").len() == 3, "no duplicate writes");
                crate::launch_view::close_instant(&app_now(), window);
                app_now().engine.borrow_mut().select(&Session::new("mike"));
                crate::pump();
                true
            }),
        ),
        (
            "retired tier",
            Box::new(|app, _, _| {
                if view().session != "mike" || !view().tiered
                    || app.engine.borrow().conversation("mike").is_none_or(|c| c.loading())
                {
                    return false;
                }
                check(
                    app.engine.borrow().roster().find("mike").is_some_and(|a| a.model == "missing-id"),
                    "the existing chat still uses its retired model",
                );
                check(press(&pill()), "open Mike's retired tier");
                true
            }),
        ),
        unselected_then("Opening a retired tier", 3, 0, Key::Return),
        unselected_then("Return on a retired tier", 3, 0, " "),
        unselected_then("Space on a retired tier", 3, 0, Key::DownArrow),
        unselected_then("Previewing the first tier", 3, 0, Key::Return),
        (
            "Mike's tier confirmed",
            Box::new(|app, _, _| {
                let calls = posts("/agent-llm");
                if calls.len() < 4 || view().model != "Atelier"
                    || app.engine.borrow().roster().find("mike").is_none_or(|a| a.model != "desk")
                {
                    return false;
                }
                check(
                    calls.len() == 4
                        && calls[3]["body"] == json!({"session":"mike","model":"desk","effort":""}),
                    &format!("Down then Return selects the first tier once for Mike ({calls:?})"),
                );
                check(
                    element("model-picker").is_none() && report().composer_focused
                        && label(&pill()) == "Atelier",
                    "Mike's updated tier returns focus to his composer",
                );
                // Include the empty id to let the fixture accept explicit Default.
                let models: Vec<_> = std::iter::once(json!({"id":""}))
                    .chain((1..=LAST_PERSONAL).map(|n| json!({"id":format!("listed-{n}")})))
                    .collect();
                let empty = json!({"providers":{
                    "gateway":{"models":[]},
                    "codex":{"models":models}
                }});
                check(control("/__control/catalog", &empty).is_ok(), "Host offers zero tiers");
                app.engine.borrow_mut().reconnect();
                crate::pump();
                true
            }),
        ),
        (
            "empty tier catalog",
            Box::new(|app, _, _| {
                let engine = app.engine.borrow();
                if engine.connection_state() != "live" || !engine.model_catalog_loaded()
                    || !engine.session_tiers("mike").is_empty() || view().session != "mike"
                {
                    return false;
                }
                drop(engine);
                check(press(&pill()), "open the empty picker");
                true
            }),
        ),
        unselected_then("Opening the empty picker", 0, 1, Key::Return),
        unselected_then("Return without any tiers", 0, 1, " "),
        unselected_then("Space without any tiers", 0, 1, Key::Tab),
        unselected_then("Tab to the profile action", 0, 1, Key::Return),
        (
            "explicit profile",
            Box::new(|app, window, _| {
                if window.get_overlay() != "profile" {
                    return false;
                }
                check(
                    window.global::<ProfileBridge>().get_info().session == "mike"
                        && element("model-picker").is_none()
                        && posts("/agent-llm").len() == 4,
                    "Tab then Return explicitly opens Mike's profile without another write",
                );
                window.global::<ProfileBridge>().invoke_close();
                // A raw service offered alongside the gateway uses the personal picker.
                let personal = json!({"session":"mike","set":{
                    "backend":"codex","model":"private-id","effort":""
                }});
                check(control("/__control/agent", &personal).is_ok(), "move Mike to a personal model");
                app.engine.borrow_mut().refresh_agents();
                crate::pump();
                true
            }),
        ),
        (
            "unknown personal model",
            Box::new(|app, window, _| {
                if !window.get_overlay().is_empty() || view().tiered
                    || app.engine.borrow().roster().find("mike").is_none_or(|a| a.model != "private-id")
                {
                    return false;
                }
                // A profile that just closed can have a queued one-tick
                // focus return. Open the picker in that same turn.
                app.focus_composer();
                check(press(&pill()), "open the personal picker");
                true
            }),
        ),
        personal_then("Opening the personal picker", Key::Return),
        personal_then("Return without a checked model", " "),
        personal_then("Space without a checked model", Key::End),
        (
            "scroll the preview out of sight",
            Box::new(|_, window, _| {
                let Some((last, clip @ (x, y, w, h))) = model_bounds(window, LAST_PERSONAL) else { return false };
                let Some((first, _)) = model_bounds(window, 0) else { return false };
                if !within(&last, &clip) || first.1 >= y {
                    return false;
                }
                headless::wheel(x + w / 2., y + h / 2., y - first.1 + h);
                true
            }),
        ),
        (
            "hidden personal preview",
            Box::new(|_, window, _| {
                let Some((last, clip)) = model_bounds(window, LAST_PERSONAL) else { return false };
                let Some((first, _)) = model_bounds(window, 0) else { return false };
                if last.1 < clip.1 + clip.3 || !within(&first, &clip) {
                    return false;
                }
                headless::press(Key::Return);
                true
            }),
        ),
        personal_then("Return on a hidden preview", " "),
        personal_then("Space on a hidden preview", Key::Home),
        personal_then("Previewing Default", Key::Return),
        (
            "explicit personal default",
            Box::new(|app, window, _| {
                let calls = posts("/agent-llm");
                if calls.len() < 5 || app.engine.borrow().roster().find("mike")
                    .is_none_or(|a| !a.model.is_empty())
                {
                    return false;
                }
                check(
                    calls.len() == 5 && calls[4]["body"] == json!({"session":"mike","model":"","effort":""})
                        && element("model-picker").is_none() && report().composer_focused
                        && posts("/send").is_empty(),
                    &format!("only Home then Return selects Default once: {calls:?}"),
                );
                crate::launch_view::open_instant(&app_now(), window);
                true
            }),
        ),
        (
            "new chat backend changes",
            Box::new(|app, window, _| {
                if !window.global::<LaunchHub>().get_instant_open() {
                    return false;
                }
                let id = app.active_id();
                let picker = window.global::<MentionBridge>();
                picker.invoke_open_model_popover(id.clone());
                picker.invoke_pick_backend(id.clone(), 1);
                check(!picker.get_managed_mode() && picker.get_backend_index() == 1
                    && picker.get_model_index() == 0 && picker.get_effort_index() == 0,
                    "switching backend starts at personal defaults");
                picker.invoke_pick_model(id.clone(), 1);
                check(picker.get_model_index() == 1, "select the listed personal model");
                picker.invoke_pick_backend(id.clone(), 0);
                check(picker.get_managed_mode() && picker.get_model_index() == -1
                    && picker.get_model_labels().row_count() == 0,
                    "switching to the empty gateway leaves no hidden selection");
                picker.invoke_pick_backend(id, 1);
                check(picker.get_model_index() == 0 && posts("/agent-llm").len() == 5,
                    "switching back clears the previous model without writing to Mike");
                crate::launch_view::close_instant(&app_now(), window);
                true
            }),
        ),
    ];
    run_stages(stages);
}
