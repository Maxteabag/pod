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
            if visible(window)
                && engine.provider_offered()
                && engine.provider().manifest.is_some()
                && engine.provider().balance.is_none()
                && !engine.provider().loading_balance
            {
                engine.refresh_provider_balance("");
            }
        }
        show(app, window);
    }
}

pub fn wire(window: &AppWindow) {
    let bridge = window.global::<ProviderBridge>();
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
