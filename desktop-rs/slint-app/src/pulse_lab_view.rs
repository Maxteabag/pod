//! Connected Host Pulse Lab settings bindings (`GET/PATCH /pulse-lab`, `POST /pulse-lab/{tier}/refresh`).

use std::time::{SystemTime, UNIX_EPOCH};

use clarp_engine::Change;
use clarp_presenter::pulse_lab as present;
use slint::{ComponentHandle, ModelRc, VecModel};

use crate::control::bindings::*;
use crate::{App, AppWindow, PulseLabBridge, PulseLabTierRow};

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

fn model<T: Clone + 'static>(items: impl IntoIterator<Item = T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items.into_iter().collect::<Vec<_>>()))
}

pub fn visible(window: &AppWindow) -> bool {
    window.get_surface() == "settings"
        && window.get_settings_scope() == "host"
        && window.get_settings_category() == "pulse_lab"
        && window.get_settings_query().is_empty()
}

pub fn enter(app: &App, window: &AppWindow) {
    {
        let mut engine = app.engine.borrow_mut();
        if engine.pulse_lab_offered() && engine.connected() && !engine.pulse_lab().busy() {
            engine.load_pulse_lab();
        }
    }
    show(app, window);
}

pub fn show(app: &App, window: &AppWindow) {
    let engine = app.engine.borrow();
    let state = engine.pulse_lab();
    let offered = state.offered == Some(true);
    let now = now_ms();

    let rows: Vec<PulseLabTierRow> = state
        .tiers
        .iter()
        .map(|tier| PulseLabTierRow {
            id: tier.id.as_str().into(),
            dashboard_id: tier.dashboard_id.as_str().into(),
            title: tier.title.as_str().into(),
            description: tier.description.as_str().into(),
            how_it_works: tier.how_it_works.as_str().into(),
            usage_tier: tier.usage_tier.as_str().into(),
            usage_label: present::usage_tier_label(&tier.usage_tier).into(),
            enabled: tier.enabled,
            status: tier.status.as_str().into(),
            status_label: present::status_label(&tier.status, tier.enabled).into(),
            runtime_badge: present::runtime_badge(&tier.backend, &tier.model).into(),
            telemetry: present::telemetry_line(tier, now).into(),
            last_error: tier.last_error.as_deref().unwrap_or_default().into(),
        })
        .collect();

    let bridge = window.global::<PulseLabBridge>();
    bridge.set_offered(offered);
    bridge.set_online(engine.connected());
    bridge.set_busy(state.busy());
    bridge.set_usage_warning(state.usage_warning.as_str().into());
    bridge.set_default_runtime(
        present::runtime_badge(&state.default_backend, &state.default_model).into(),
    );
    bridge.set_error(state.error.as_str().into());
    bridge.set_tiers(model(rows));
}

pub fn refresh_changes(app: &App, window: &AppWindow, changes: &[Change]) {
    if changes.iter().any(|change| {
        matches!(
            change,
            Change::ServerInfo | Change::Connection | Change::Endpoint | Change::PulseLab
        )
    }) {
        {
            let mut engine = app.engine.borrow_mut();
            let state = engine.pulse_lab();
            if visible(window)
                && state.offered == Some(true)
                && engine.connected()
                && !state.loaded
                && !state.busy()
            {
                engine.load_pulse_lab();
            }
        }
        show(app, window);
    }
}

pub fn poll(app: &App, window: &AppWindow) {
    if !visible(window) {
        return;
    }
    let mut engine = app.engine.borrow_mut();
    if engine.pulse_lab_offered() && engine.connected() && !engine.pulse_lab().busy() {
        engine.load_pulse_lab();
    }
}

pub fn wire(window: &AppWindow) {
    let bridge = window.global::<PulseLabBridge>();
    bridge.bind_refresh(|| {
        with_page(|app, window| {
            app.engine.borrow_mut().load_pulse_lab();
            show(app, window);
        })
    });
    bridge.bind_toggle_tier(|tier_id| {
        with_page(|app, window| {
            app.engine.borrow_mut().toggle_pulse_lab_tier(&tier_id);
            show(app, window);
        })
    });
    bridge.bind_refresh_tier(|tier_id| {
        with_page(|app, window| {
            app.engine.borrow_mut().refresh_pulse_lab_tier(&tier_id);
            show(app, window);
        })
    });
    bridge.bind_open_dashboard(|dashboard_id| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            crate::dashboards_view::open_standalone(&app, &window, &dashboard_id);
        }
    });
}

fn with_page(f: impl FnOnce(&App, &AppWindow)) {
    if let (Some(app), Some(window)) = (crate::app(), crate::window())
        && visible(&window)
    {
        f(&app, &window);
    }
}
