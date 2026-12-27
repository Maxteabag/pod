//! The Proactive thinking audit, opened from its Settings row: a corrected
//! reply and a deep research among the checks, each in plain words.
use super::native_ui_checks::element;
use super::*;
use slint::platform::Key;

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push(("open the audit", Box::new(|app, w, _| {
        if !app.engine.borrow().proactive_audit_offered() {
            return false;
        }
        crate::proactive_audit_view::open(app, w);
        true
    })));
    let to = out.to_owned();
    stages.push(("its checks", Box::new(move |_, w, elapsed| {
        let bridge = w.global::<crate::ProactiveAuditBridge>();
        if (bridge.get_rows().row_count() == 0 && elapsed < Duration::from_secs(8)) || elapsed < Duration::from_millis(400) {
            return false;
        }
        shot(&to, "audit-01-checks");
        let rows: Vec<_> = bridge.get_rows().iter().map(|r| (r.title.to_string(), r.outcome.to_string(), r.line.to_string())).collect();
        check(rows.len() == 5, &format!("every check is listed: {rows:?}"));
        if clarp_core::i18n::current() == "en" {
            check(rows[0].1 == "Edited the reply" && rows[3].0 == "Lingering" && rows[3].2 == "Quiet hours", "in plain words");
            check(bridge.get_rows().row_data(1).is_some_and(|r| r.detail.starts_with("Deep research")), "deep research says so");
        }
        let boxes: Vec<_> = (0..5).filter_map(|i| element(&format!("audit-row:{i}")).map(|e| (e.absolute_position().y, e.size().height))).collect();
        check(boxes.len() >= 2 && boxes.windows(2).all(|b| b[0].0 + b[0].1 <= b[1].0 + 1.), &format!("no check is drawn over another: {boxes:?}"));
        headless::press(Key::Escape);
        true
    })));
    stages.push(("closed", Box::new(|_, w, _| {
        if !w.get_overlay().is_empty() {
            return false;
        }
        check(true, "Escape closes the audit");
        true
    })));
}
