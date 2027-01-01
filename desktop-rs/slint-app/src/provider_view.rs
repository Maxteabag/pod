//! Connected Host Unified Pod Provider, Verify Privacy, and OAuth2 PKCE Connectors bindings.
//!
//! Strictly capability-gated on `managed_pod_v1` (Contract 287) or an explicit Provider URL.
//! Completely inactive in `self_hosted` mode.

use clarp_core::tr;
use clarp_engine::Change;
use clarp_presenter::provider as present;
use slint::{ComponentHandle, ModelRc, VecModel};

use crate::control::bindings::*;
use crate::{App, AppWindow, ProviderBridge, ProviderConnectorRow};

fn model<T: Clone + 'static>(items: impl IntoIterator<Item = T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items.into_iter().collect::<Vec<_>>()))
}

pub fn visible(window: &AppWindow) -> bool {
    window.get_surface() == "settings"
        && window.get_settings_scope() == "host"
        && window.get_settings_category() == "provider"
        && window.get_settings_query().is_empty()
}

pub fn enter(app: &App, window: &AppWindow) {
    {
        let mut engine = app.engine.borrow_mut();
        if engine.provider_offered() {
            if engine.provider().manifest.is_none() && !engine.provider().loading_manifest {
                engine.discover_provider();
            }
            if engine.connected()
                && engine.provider().privacy.device_key.is_none()
                && !engine.provider().verifying_privacy
            {
                engine.verify_privacy();
            }
        }
    }
    crate::connectors::sync_host(app, true);
    show(app, window);
}

pub fn show(app: &App, window: &AppWindow) {
    accounts(app, window);
    let (vm, online, busy, error) = {
        let engine = app.engine.borrow();
        let state = engine.provider();
        let vm = present::project(state, engine.server_name());
        (vm, engine.connected(), state.busy(), state.error.clone())
    };

    let (connectors_busy, connectors_failed, connectors_notice, connectors): (
        bool,
        bool,
        String,
        Vec<ProviderConnectorRow>,
    ) = if vm.offered {
        crate::connectors::host_provider_connectors(app)
    } else {
        (false, false, String::new(), Vec::new())
    };

    let bridge = window.global::<ProviderBridge>();
    bridge.set_offered(vm.offered);
    bridge.set_online(online);
    bridge.set_busy(busy);
    bridge.set_provider_name(vm.provider_name.into());
    if !vm.provider_url.is_empty() && bridge.get_provider_url().is_empty() {
        bridge.set_provider_url(vm.provider_url.into());
    }
    bridge.set_billing_badge(vm.billing_badge.into());
    bridge.set_balance_label(vm.balance_label.into());
    bridge.set_usage_summary(vm.usage_summary.into());
    bridge.set_privacy_status(vm.privacy_status.into());
    bridge.set_privacy_badge(vm.privacy_badge.into());
    bridge.set_privacy_detail(vm.privacy_detail.into());
    bridge.set_error(error.into());
    bridge.set_connectors_busy(connectors_busy);
    bridge.set_connectors_failed(connectors_failed);
    bridge.set_connectors_notice(connectors_notice.into());
    bridge.set_connectors(model(connectors));
}

pub fn refresh_changes(app: &App, window: &AppWindow, changes: &[Change]) {
    if changes.iter().any(|change| {
        matches!(
            change,
            Change::ServerInfo | Change::Connection | Change::Endpoint | Change::Provider
        )
    }) {
        {
            let mut engine = app.engine.borrow_mut();
            if visible(window) && engine.provider().balance_due() {
                engine.refresh_provider_balance("");
            }
        }
        show(app, window);
    }
}

pub fn wire(window: &AppWindow) {
    let bridge = window.global::<ProviderBridge>();
    bridge.bind_account_action(|action, provider, alias, value| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window())
            && accounts_visible(&window)
        {
            if action == "browser" {
                let link = window.global::<ProviderBridge>().get_verification();
                if url::Url::parse(&link).is_ok_and(|u| u.scheme() == "https") {
                    crate::view::open_page(&link);
                }
            } else {
                app.engine
                    .borrow_mut()
                    .account_action(&action, &provider, &alias, &value);
            }
        }
    });
    bridge.bind_discover_provider(|url| {
        with_page(|app, window| {
            app.engine.borrow_mut().set_provider_url(&url);
            show(app, window);
        });
    });
    bridge.bind_refresh_balance(|| {
        with_page(|app, window| {
            app.engine.borrow_mut().refresh_provider_balance("");
            show(app, window);
        });
    });
    bridge.bind_verify_privacy(|| {
        with_page(|app, window| {
            app.engine.borrow_mut().verify_privacy();
            show(app, window);
        });
    });
    bridge.bind_copy_verification(|| {
        with_page(|app, _| {
            let text = present::verification_details(app.engine.borrow().provider());
            if let Err(error) = crate::platform::clipboard::copy(&text) {
                // i18n: error line: the details could not be copied; {} is the system's reason
                app.engine
                    .borrow_mut()
                    .report_error(&tr!("Could not copy: {}", error));
            }
        });
    });
    bridge.bind_refresh_connectors(|| {
        with_page(|app, window| {
            crate::connectors::sync_host(app, true);
            show(app, window);
        });
    });
    bridge.bind_connect_connector(|id| {
        with_page(|app, window| {
            crate::connectors::host_connect_by_id(app, window, &id);
        });
    });
    bridge.bind_disconnect_connector(|id| {
        with_page(|app, window| {
            crate::connectors::host_disconnect_by_id(app, window, &id);
        });
    });
    bridge.bind_toggle_connector_approval(|id| {
        with_page(|app, window| {
            crate::connectors::host_toggle_policy_by_id(app, window, &id);
        });
    });
}

fn with_page(f: impl FnOnce(&App, &AppWindow)) {
    if let (Some(app), Some(window)) = (crate::app(), crate::window())
        && visible(&window)
    {
        f(&app, &window);
    }
}

pub(crate) fn accounts_visible(window: &AppWindow) -> bool {
    window.get_surface() == "settings"
        && window.get_settings_scope() == "host"
        && window.get_settings_category() == "accounts"
        && window.get_settings_query().is_empty()
}

fn accounts(app: &App, window: &AppWindow) {
    let engine = app.engine.borrow();
    let page = engine.accounts_page();
    let desk = &page.desk;
    let mut rows = Vec::new();
    let switches = &desk["switching"];
    let mut notice = page.notice.clone();
    if notice.is_empty() && switches["can_enable"] == true {
        notice = switches["saved"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(provider, count)| {
                format!(
                    "You have {count} {} accounts.",
                    if provider == "codex" {
                        "Codex"
                    } else {
                        "Claude"
                    }
                )
            })
            .collect::<Vec<_>>()
            .join(" ");
    }
    if notice.is_empty() {
        notice = switches["message"].as_str().unwrap_or_default().to_string();
    }
    if desk["error"].is_string() || (desk["stale"] == true && desk["observed_at"].is_number()) {
        notice = "Account readings may be out of date. Refresh to check.".to_string();
    }
    for (id, name) in [("codex", "Codex"), ("claude", "Claude")] {
        let auth = page.auth["backends"]
            .as_array()
            .and_then(|list| list.iter().find(|row| row["id"] == id));
        let signed = auth.is_some_and(|r| {
            r["installed"] == true
                && (r["logged_in"] == true
                    || r["credential_present"] == true
                    || (id == "claude" && !page.claude))
        });
        let mut any = false;
        for a in desk["accounts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|a| a["provider"] == id)
        {
            any = true;
            let alias = a["alias"].as_str().unwrap_or_default();
            let title = a["display_alias"].as_str().unwrap_or(alias);
            let mut detail = vec![a["email"].as_str().unwrap_or_default().to_string()];
            if a["active"] == true {
                detail.push("In use".to_string());
            }
            if let Some(plan) = a["plan"].as_str() {
                detail.push(plan.to_string());
            }
            for w in a["windows"].as_array().into_iter().flatten() {
                if let Some(left) = w["remaining_ratio"].as_f64() {
                    detail.push(format!(
                        "{} {:.0}% left",
                        w["label"].as_str().unwrap_or(""),
                        left * 100.
                    ));
                }
            }
            rows.push(crate::AccountItem {
                title: format!("{name} · {title}").into(),
                provider: id.into(),
                alias: alias.into(),
                detail: detail
                    .into_iter()
                    .filter(|v| !v.is_empty())
                    .collect::<Vec<_>>()
                    .join(" · ")
                    .into(),
                can_switch: switches["enabled"] == true
                    && a["active"] != true
                    && a["can_switch"] == true
                    && a["saved"] == true,
                can_rename: page.add && a["saved"] == true,
                ..Default::default()
            });
        }
        if signed || any {
            let detail = if !any {
                auth.and_then(|r| r["account"].as_str())
                    .filter(|name| !name.is_empty())
                    .unwrap_or("Current account")
            } else {
                ""
            };
            let allowed = page.add && (id == "codex" || page.claude);
            if !any || allowed {
                rows.push(crate::AccountItem {
                    title: name.into(),
                    provider: id.into(),
                    can_add: allowed,
                    detail: if page.add && id == "claude" && !page.claude {
                        "This Mac supports one Claude sign-in.".into()
                    } else {
                        detail.into()
                    },
                    ..Default::default()
                });
            }
        }
    }
    if rows.is_empty() && !page.busy && notice.is_empty() {
        notice = "No signed-in Claude or Codex accounts found.".to_string();
    }
    let bridge = window.global::<ProviderBridge>();
    bridge.set_accounts_offered(page.offered);
    bridge.set_accounts_busy(page.busy);
    bridge.set_accounts_enable(switches["can_enable"] == true);
    bridge.set_accounts_message(notice.into());
    bridge.set_accounts(model(rows));
    bridge.set_signing(page.provider.clone().into());
    bridge.set_verification(
        page.challenge["verification_url"]
            .as_str()
            .unwrap_or_default()
            .into(),
    );
    bridge.set_user_code(
        page.challenge["user_code"]
            .as_str()
            .unwrap_or_default()
            .into(),
    );
    bridge.set_needs_code(page.challenge["awaiting_code"] == true);
}
