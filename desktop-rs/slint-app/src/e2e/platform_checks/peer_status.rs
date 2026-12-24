//! The status in a repair dialog belongs to the saved peer. The shortcut
//! bar continues to describe the primary Host, including during a retry.
use super::*;
use crate::{AppWindow, ConnectionBridge, HostDownBridge};
use all_hosts_checks::{peer_control, peer_requests, peer_url};
use i_slint_core::{
    item_tree::ItemRc,
    items::{Clip, ComplexText, Flickable, SimpleText},
    window::WindowInner,
};
use native_ui_checks::{click, element};
use row_overlap_checks::rect as bounds;
use serde_json::json;

fn link() -> String {
    std::env::var("CLARP_BASE_URL").unwrap()
}

fn hold(on: bool) {
    check(
        peer_control(
            "/__control/native-hold",
            &json!({"kind":"connection-pair","hold":on}),
        )
        .is_ok(),
        &format!("hold peer exchange = {on}"),
    );
}

fn check_states(w: &AppWindow, words: &str, busy: bool) {
    let label = |id| element(id).and_then(|e| e.accessible_label());
    let translated = |s| clarp_core::i18n::translate("", s, "", None, &[]);
    check(
        w.get_repair_target() == peer_url().as_str()
            && label("shortcut-status").as_deref() == Some(translated("Connected").as_str())
            && label(if busy { "connection-submit" } else { "connection-status" }).as_deref()
                == Some(translated(words).as_str()),
        &format!("primary stays Connected while peer reads {words}"),
    );
    check(
        element("connection-hosts-heading").is_none(),
        "no empty saved Host list during repair",
    );
    let tree = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    check(
        chrome_layout_checks::descendant(&tree, "connection-forget")
            .is_none_or(|b| !b.is_visible())
            && element("connection-submit").and_then(|b| b.accessible_enabled()) == Some(!busy),
        "peer repair hides Forget and blocks repeat submission when busy",
    );
}

// A reachable submit button alone is insufficient. An error may be in the
// item tree but entirely below the form's viewport.
fn feedback(w: &AppWindow) {
    let message = w.global::<ConnectionBridge>().get_dialog_error();
    let tree = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let card = chrome_layout_checks::descendant(&tree, "connection-card").unwrap();
    let mut visible = None;
    row_overlap_checks::visit(&card, &mut |node| {
        if (node.downcast::<SimpleText>().is_some() || node.downcast::<ComplexText>().is_some())
            && node.is_visible()
            && let Some(place) = gallery::errorbar::label_bounds(node, &message)
        {
            let fits = chrome_layout_checks::ancestors(node.clone())
                .filter(|a| {
                    a.downcast::<Flickable>().is_some()
                        || a.downcast::<Clip>().is_some_and(|c| c.as_pin_ref().clip())
                })
                .all(|a| within(&place, &bounds(&a)));
            visible = Some((place, fits));
            return true;
        }
        false
    });
    check(
        !message.is_empty() && visible.is_some_and(|(_, fits)| fits),
        &format!("peer refusal inside its scroll clip {visible:?}"),
    );
}

fn device_key_visible(w: &AppWindow) {
    let tree = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let position = chrome_layout_checks::descendant(&tree, "connection-device-key").and_then(|input| {
        let body = chrome_layout_checks::ancestors(input.clone())
            .find(|item| item.downcast::<Flickable>().is_some())?;
        Some((bounds(&input), bounds(&body)))
    });
    check(
        position.is_some_and(|(input, body)| within(&input, &body)),
        &format!("access key stays above refusal feedback: {position:?}"),
    );
}

fn feedback_view(w: &AppWindow) -> Option<(Rect, Rect)> {
    let tree = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let message = chrome_layout_checks::descendant(&tree, "connection-feedback")?;
    let viewport = chrome_layout_checks::ancestors(message.clone())
        .find(|i| i.downcast::<Flickable>().is_some())?;
    Some((bounds(&message), bounds(&viewport)))
}

pub(super) fn extend(stages: &mut Vec<Stage>, out: String) {
    let refused = out.clone();
    let long = out.clone();
    let bottom = out.clone();
    stages.push((
        "enable the saved peer",
        Box::new(|app, w, _| {
            crate::look::set_pref(&app_now(), w, "shortcutbar", "on");
            let primary = link();
            app.engine.borrow_mut().settings_mut().set(
                clarp_core::hosts::KEY,
                json!([{"url":primary,"name":"Fake Host"},{"url":peer_url(),"name":"Peer Host"}]),
            );
            app.engine.borrow_mut().set_all_hosts(true);
            crate::pump();
            true
        }),
    ));
    stages.push((
        "repair the saved peer",
        Box::new(|app, w, _| {
            if app
                .engine
                .borrow()
                .repair_state(&peer_url())
                .is_none_or(|(state, _)| state != "live")
            {
                return false;
            }
            w.global::<HostDownBridge>()
                .invoke_act(peer_url().into(), "address".into());
            true
        }),
    ));
    stages.push((
        "edit the peer key",
        Box::new(|_, w, t| {
            if t < Duration::from_millis(400) || w.get_overlay() != "connection" {
                return false;
            }
            if !click("connection-device-key") {
                return false;
            }
            headless::type_text("wrong-token");
            w.window().set_size(slint::LogicalSize::new(720., 260.));
            true
        }),
    ));
    stages.push((
        "submit from a short window",
        Box::new(|_, _, t| t >= Duration::from_millis(400) && click("connection-submit")),
    ));
    stages.push((
        "show peer refusal by the actions",
        Box::new(move |app, w, t| {
            let engine = app.engine.borrow();
            if t < Duration::from_millis(600)
                || engine
                    .repair_state(&peer_url())
                    .is_none_or(|(s, e)| s != "unauthorized" || e.is_empty())
            {
                return false;
            }
            drop(engine);
            check_states(w, "Sign in again", false);
            feedback(w);
            device_key_visible(w);
            shot(&refused, "connection-refused");
            w.global::<ConnectionBridge>().invoke_repair_peer(
                peer_url().into(),
                peer_url().into(),
                "long-refusal".into(),
                false,
            );
            true
        }),
    ));
    stages.push((
        "retry below a multiline refusal",
        Box::new(move |_, w, t| {
            let message = w.global::<ConnectionBridge>().get_dialog_error();
            if t < Duration::from_millis(450) || !message.contains("Check the saved Host.") {
                return false;
            }
            let card = element("connection-card").map(|e| rect(&e));
            for id in ["connection-cancel", "connection-submit"] {
                let action = element(id).map(|e| rect(&e));
                check(
                    card.zip(action).is_some_and(|(box_, a)| within(&a, &box_)),
                    &format!("long refusal leaves {id} {action:?} inside {card:?}"),
                );
            }
            check(
                element("connection-feedback")
                    .and_then(|e| e.accessible_label())
                    .as_deref()
                    == Some(message.as_str()),
                "the full refusal stays accessible",
            );
            device_key_visible(w);
            shot(&long, "connection-long");
            if let Some((message, view)) = feedback_view(w) {
                check(
                    (message.1 - view.1).abs() < 1.1 && message.3 > view.3 && view.3 >= 16.,
                    "the refusal opens at its first line",
                );
                headless::wheel(view.0 + view.2 / 2., view.1 + view.3 / 2., -560.);
            } else {
                check(false, "missing scrollable refusal");
            }
            true
        }),
    ));
    stages.push((
        "read the end of the refusal and retry",
        Box::new(move |_, w, t| {
            if t < Duration::from_millis(550) {
                return false;
            }
            let place = feedback_view(w);
            check(
                place.is_some_and(|(text, view)| {
                    text.1 < view.1 && (text.1 + text.3 - view.1 - view.3).abs() <= 1.1
                }),
                &format!("the last line is visible at {place:?}"),
            );
            device_key_visible(w);
            shot(&bottom, "connection-long-end");
            check(
                click("connection-submit"),
                "retry before resizing the window",
            );
            true
        }),
    ));
    stages.push((
        "retry reached only the saved peer",
        Box::new(|app, w, t| {
            if t < Duration::from_millis(450) {
                return false;
            }
            check(
                app.engine
                    .borrow()
                    .repair_state(&peer_url())
                    .is_some_and(|(s, e)| {
                        s == "unauthorized" && !e.is_empty() && !e.contains("Check the saved Host.")
                    })
                    && peer_requests("GET", "/server-info")
                        .iter()
                        .filter(|r| r["authorization"] == "Bearer wrong-token")
                        .count()
                        == 2,
                "retry sent the edited key twice only to the peer",
            );
            hold(true);
            w.window().set_size(slint::LogicalSize::new(1280., 800.));
            true
        }),
    ));
    stages.push((
        "try pairing instead",
        Box::new(|_, _, t| {
            if t < Duration::from_millis(400) || !click("connection-code") {
                return false;
            }
            headless::type_text("123456");
            true
        }),
    ));
    stages.push((
        "start pairing the peer",
        Box::new(|_, _, t| t >= Duration::from_millis(250) && click("connection-pair")),
    ));
    stages.push((
        "cancel a pending repair",
        Box::new(move |app, w, t| {
            if t < Duration::from_millis(450)
                || peer_requests("HELD", "/pairing/exchange").is_empty()
            {
                return false;
            }
            check_states(w, "Pairing…", true);
            check(
                app.engine
                    .borrow()
                    .repair_state(&peer_url())
                    .is_some_and(|(s, _)| s == "pairing"),
                "the peer exchange is still pending",
            );
            shot(&out, "connection-peer");
            check(click("connection-cancel"), "click Cancel during pairing");
            true
        }),
    ));
    stages.push((
        "release the late peer response",
        Box::new(|app, w, t| {
            if t < Duration::from_millis(250) {
                return false;
            }
            check(
                w.get_overlay().is_empty()
                    && app.engine.borrow().repair_state(&peer_url()) == Some(("live", "")),
                "Cancel dropped the pending peer repair",
            );
            hold(false);
            true
        }),
    ));
    stages.push((
        "verify the primary and saved peer",
        Box::new(|app, _, t| {
            if t < Duration::from_millis(450) {
                return false;
            }
            let engine = app.engine.borrow();
            check(
                engine.base_url() == link()
                    && engine.connection_state() == "live"
                    && engine.repair_state(&peer_url()) == Some(("live", ""))
                    && posts("/pairing/exchange").len() == 1
                    && peer_requests("POST", "/pairing/exchange").len() == 1,
                "the late reply preserved both connections and the pairing target",
            );
            true
        }),
    ));
}
