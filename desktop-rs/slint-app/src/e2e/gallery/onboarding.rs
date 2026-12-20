//! Project the first-run page and outage reasons into the isolated gallery.
//! No connection, pairing, installation or clipboard operations are performed.
use super::*;
use crate::{AppWindow, HostDownBridge};
use clarp_core::host_down::Reason;
use clarp_engine::host_down::{HostDownStatus, HostDownView};
use native_ui_checks::{click, element};

const LOCAL: &str = "http://127.0.0.1:9";

fn fits(w: &AppWindow, id: &str) {
    let bounds = element(id).as_ref().map(rect);
    check(
        in_window(w, bounds),
        &format!("{id} fits the window at {bounds:?}"),
    );
}

fn page(reason: Reason, fresh: bool) -> crate::HostDownPanel {
    let now = chrono::Utc::now().timestamp_millis();
    crate::host_down_view::panel(&HostDownView {
        url: LOCAL.into(),
        label: if fresh {
            "This computer"
        } else {
            "Studio workstation"
        }
        .into(),
        reason,
        since_ms: now - 60000,
        last_ok_ms: (!fresh).then_some(now - 120000),
        status: HostDownStatus::RetryIn(Duration::from_secs(15)),
        back_online: false,
        action: reason.action(),
        switch: !fresh,
        detail: "No response to the last connection attempt".into(),
    })
}

fn frame(out: &str, name: &'static str, inspect: fn(&AppWindow)) -> Stage {
    let out = out.to_owned();
    (
        name,
        Box::new(move |_, w, elapsed| {
            if elapsed < Duration::from_millis(350) {
                return false;
            }
            shot(&out, name);
            inspect(w);
            true
        }),
    )
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push((
        "open first run",
        Box::new(|_, w, _| {
            let bridge = w.global::<HostDownBridge>();
            bridge.set_page(page(Reason::ServerStopped, true));
            bridge.set_full_page(true);
            bridge.set_invite_enabled(true);
            true
        }),
    ));
    stages.push(frame(out, "welcome", |w| {
        for id in [
            "host-down-page-title",
            "onboarding-invite",
            "onboarding-demo",
            "onboarding-show-install",
            "onboarding-pair-remote",
        ] {
            fits(w, id);
        }
        check(click("onboarding-demo"), "open the example");
    }));
    stages.push(frame(out, "welcome-plan", |w| {
        fits(w, "onboarding-demo-reply");
        fits(w, "onboarding-demo-next");
        check(click("onboarding-demo-next"), "switch examples");
    }));
    stages.push(frame(out, "welcome-reminder", |w| {
        fits(w, "onboarding-demo-reply");
        check(
            element("onboarding-demo-reply")
                .and_then(|e| e.accessible_label())
                .is_some_and(|label| label.contains("feedback")),
            "second example is visible",
        );
        check(click("onboarding-demo"), "close the example");
    }));
    stages.push((
        "reveal setup",
        Box::new(|_, _, elapsed| {
            elapsed >= Duration::from_millis(250) && click("onboarding-show-install")
        }),
    ));
    stages.push(frame(out, "welcome-setup", |w| {
        for id in [
            "onboarding-install-cmd",
            "onboarding-copy-install",
            "onboarding-pair-remote",
        ] {
            fits(w, id);
        }
        w.global::<HostDownBridge>().set_show_install(false);
    }));
    for reason in [
        Reason::AuthExpired,
        Reason::WrongAddress,
        Reason::TailscaleOff,
        Reason::HostAsleep,
        Reason::Unknown,
    ] {
        let out = out.to_owned();
        let mut changed = None;
        stages.push((
            reason.id(),
            Box::new(move |_, w, elapsed| {
                let bridge = w.global::<HostDownBridge>();
                if !bridge.get_full_page() || bridge.get_page().reason != reason.id() {
                    bridge.set_page(page(reason, false));
                    bridge.set_full_page(true);
                    changed = Some(elapsed);
                    return false;
                }
                if elapsed - *changed.get_or_insert(elapsed) < Duration::from_millis(350) {
                    return false;
                }
                shot(&out, &format!("outage-{}", reason.id()));
                fits(w, "host-down-switch");
                fits(w, &format!("host-down-copy:{LOCAL}"));
                if let Some(action) = reason.action() {
                    fits(w, &format!("host-down-action:{}", action.id()));
                }
                true
            }),
        ));
    }
    stages.push((
        "show offline banner",
        Box::new(|_, w, _| {
            let bridge = w.global::<HostDownBridge>();
            bridge.set_full_page(false);
            bridge.set_device_offline(true);
            true
        }),
    ));
    stages.push(frame(out, "offline", |w| fits(w, "device-offline")));
}
