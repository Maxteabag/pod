//! The Proactive thinking audit dialog (`ui/proactive_audit.slint`), opened
//! from Settings: what each background check decided and why.

use slint::ComponentHandle;

use crate::control::bindings::*;
use crate::{App, AppWindow, AuditRow, ProactiveAuditBridge};

pub const OVERLAY: &str = "proactive-audit";

pub fn open(app: &App, window: &AppWindow) {
    app.engine.borrow_mut().read_proactive_audit();
    sync(app, window);
    crate::commands::open_overlay(app, window, OVERLAY);
}

/// Shows what the engine holds, while the dialog is open.
pub fn refresh(app: &App, window: &AppWindow) {
    if *app.overlay.borrow() == OVERLAY {
        sync(app, window);
    }
}

fn sync(app: &App, window: &AppWindow) {
    let engine = app.engine.borrow();
    let entries = engine.proactive_audit();
    let rows = clarp_presenter::proactive_audit::rows(entries.unwrap_or_default(), &chrono::Local::now())
        .into_iter()
        .map(|row| AuditRow {
            title: row.title.into(),
            detail: row.detail.into(),
            outcome: row.outcome.into(),
            failed: row.failed,
            line: row.line.into(),
        })
        .collect();
    let bridge = window.global::<ProactiveAuditBridge>();
    crate::model_sync::sync_model_rc(&bridge.get_rows(), rows, |model| bridge.set_rows(model));
    bridge.set_loading(engine.proactive_audit_loading());
    bridge.set_note(if entries.is_none() { clarp_presenter::proactive_audit::unread().into() } else { Default::default() });
}

pub fn wire(window: &AppWindow) {
    let bridge = window.global::<ProactiveAuditBridge>();
    bridge.bind_refresh(|| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            app.engine.borrow_mut().read_proactive_audit();
            sync(&app, &window);
        }
    });
    bridge.bind_close(|| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            crate::commands::close_overlay(&app, &window);
        }
    });
}
