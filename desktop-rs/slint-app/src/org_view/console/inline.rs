//! Independent read-only warnings for the existing organization editors.
//! A slow or unsupported posture endpoint must not hold up their normal
//! requests, change their busy/error state, or replace a dashboard draft.
use crate::control::bindings::*;
use super::{
    AppWindow, ComponentHandle, OrgBridge, OrgConsole, OrgHttpClient, Posture, STATE, compliance,
    epoch, model,
};
use crate::{ControlRow, OrgCompliance};
use clarp_core::org_client::compliance::Status;
use slint::Model;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use tokio::task::JoinHandle;

type Index = HashMap<String, ControlRow>;
thread_local! {
    static INDEX: RefCell<Index> = RefCell::new(Index::new());
    static REQUEST: RefCell<Option<JoinHandle<()>>> = const { RefCell::new(None) };
    static SERIAL: Cell<u64> = const { Cell::new(0) };
}

fn index(posture: &Posture) -> Index {
    let mut rows = Index::new();
    let mut seen = HashSet::new();
    for d in &posture.diagnostics {
        let Some(key) = compliance::editor_key(d) else {
            continue;
        };
        // Two IDs claiming one slug are ambiguous, even when one passes.
        if !seen.insert(key.clone()) {
            rows.remove(key.as_ref());
            continue;
        }
        if d.status != Status::Compliant && !d.organizational {
            rows.insert(key.into_owned(), compliance::control(d));
        }
    }
    rows
}

fn publish(w: &AppWindow, rows: Index) {
    INDEX.set(rows);
    let ui = w.global::<OrgCompliance>();
    ui.set_warning_revision(ui.get_warning_revision().wrapping_add(1));
}

pub(super) fn clear(w: &AppWindow) {
    SERIAL.set(SERIAL.get().wrapping_add(1));
    if let Some(task) = REQUEST.take() {
        task.abort();
    }
    if INDEX.with_borrow(|rows| !rows.is_empty()) {
        publish(w, Index::new());
    }
}

pub(super) fn refresh(w: &AppWindow) {
    clear(w);
    let b = w.global::<OrgBridge>();
    let tab = b.get_active_tab();
    if w.get_surface() != "organization"
        || !w.global::<OrgConsole>().get_allowed()
        || !matches!(
            tab.as_str(),
            "connect"
                | "setup"
                | "connectors"
                | "members"
                | "budgets"
                | "policies"
                | "skills"
                | "mcp"
                | "routing"
                | "managed-hosts"
                | "audit"
        )
    {
        return;
    }
    let Some(app) = crate::app() else { return };
    let cfg = STATE.with_borrow(|s| s.config.clone());
    if !cfg.has_session()
        || cfg.org_id.is_empty()
        || !cfg.is_org_admin()
        || cfg.effective_base_url() != b.get_server_url().as_str()
        || cfg.user_id != b.get_user_id().as_str()
        || cfg.role != b.get_user_role().as_str()
        || cfg.org_id != b.get_org_id().as_str()
    {
        return;
    }
    let client = OrgHttpClient::from_config(&cfg);
    let generation = epoch();
    let serial = SERIAL.get();
    let tab = tab.to_string();
    let runtime = app.engine.borrow().runtime();
    let task = runtime.spawn(async move {
        let result = client.compliance(&cfg.org_id, None).await;
        let _ = slint::invoke_from_event_loop(move || {
            if generation != epoch() || serial != SERIAL.get() {
                return;
            }
            let Some(w) = crate::window() else { return };
            let b = w.global::<OrgBridge>();
            if w.get_surface() == "organization"
                && b.get_active_tab() == tab.as_str()
                && w.global::<OrgConsole>().get_allowed()
                && b.get_user_id() == cfg.user_id.as_str()
                && b.get_org_id() == cfg.org_id.as_str()
                && b.get_user_role() == cfg.role.as_str()
            {
                match result {
                    Ok((posture, _)) => {
                        if matches!(tab.as_str(), "policies" | "routing" | "mcp") {
                            compliance::observe_editor(&w, &posture, false);
                        }
                        publish(&w, index(&posture));
                    }
                    Err(super::Failure::Denied) => super::denied(&w),
                    Err(_) => {}
                }
            }
        });
    });
    REQUEST.set(Some(task));
}

pub(super) fn wire(w: &AppWindow) {
    w.global::<OrgCompliance>().bind_review_inline(|key| {
        let Some(w) = crate::window() else { return };
        let c = w.global::<OrgConsole>();
        let ui = w.global::<OrgCompliance>();
        if !c.get_editable()
            || w.global::<OrgBridge>().get_busy()
            || ui.get_editor_saving()
            || ui.get_dirty()
            || !ui.get_editing().is_empty()
            || w.get_surface() != "organization"
            || !INDEX.with_borrow(|index| index.values().any(|row| row.fixable && row.key == key))
        {
            return;
        }
        let b = w.global::<OrgBridge>();
        b.invoke_select_tab("compliance".into());
        if b.get_active_tab() == "compliance" && c.get_loading() {
            super::DATA.with_borrow_mut(|d| d.inline_review = Some(key.to_string()));
        }
    });
    w.global::<OrgCompliance>().on_warnings(|keys, _, allowed| {
        if !allowed {
            return Default::default();
        }
        INDEX.with_borrow(|index| {
            model(
                keys.iter()
                    .filter_map(|key| index.get(key.as_str()).cloned())
                    .collect(),
            )
        })
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn group_budget_disclosed_slug_links_the_editor_but_writes_use_the_stable_id() {
        use clarp_core::org_client::OrgApiBuilder;
        let key = "budgets.group.grp_42.enforcement";
        let finding = json!({
            "setting_key":key, "status":"non_compliant", "control_type":"technical",
            "current_value":{"group_slug":"staff","enforcement":"soft",
                "monthly_usd_micros":10000000,"spent_usd_micros":1000000,"exhausted":false},
            "required_value":{"enforcement":"hard"}, "severity":"high",
            "framework_ids":["custom"], "violated_frameworks":["Budget §1"], "clauses":["Budget §1"],
            "remediation_action":{"method":"POST","path":"/v1/org/compliance/remediate",
                "body":{"setting_key":key}}
        });
        let mut v = json!({"org_id":"team","as_of_ms":1,"etag":"\"budget-v1\"",
            "profile":{"frameworks":[],"custom_rules":{"require_atomic_budget":true}},
            "diagnostics":[finding]});
        let posture = Posture::parse(&v, "team").unwrap();
        let rows = index(&posture);
        let warning = &rows["budgets.group.staff.enforcement"];
        assert_eq!(warning.key, key);
        assert_eq!(warning.title, "Group budget enforcement: staff");
        assert_eq!(warning.frameworks, "Custom rules");
        assert!(!rows.contains_key(key));
        let dashboard = compliance::control(&posture.diagnostics[0]);
        assert_eq!(dashboard.title, warning.title);
        let write = posture.remediate(&dashboard.key).unwrap();
        let request = OrgApiBuilder::new("https://org.test", "token")
            .compliance_write("team", write)
            .unwrap();
        assert_eq!(request.body, Some(json!({"setting_key":key})));
        assert!(
            request
                .headers
                .contains(&("If-Match".into(), "\"budget-v1\"".into()))
        );

        // An existing group may have a slug equal to another group's ID.
        // Without explicit evidence, neither it nor the previous slug matches.
        v["diagnostics"][0]["remediation_action"] = json!(null);
        for hidden in [json!(null), json!(""), json!("   "), json!(false)] {
            v["diagnostics"][0]["current_value"]["group_slug"] = hidden;
            let p = Posture::parse(&v, "team").unwrap();
            assert!(index(&p).is_empty());
            let row = compliance::control(&p.diagnostics[0]);
            assert_eq!(row.key, key);
            assert!(!row.title.contains("grp_42") && !row.title.contains("staff"));
        }
        v["diagnostics"][0]["current_value"] = json!({"enforcement":"soft"});
        assert!(index(&Posture::parse(&v, "team").unwrap()).is_empty());
        v["diagnostics"][0]["current_value"]["group_slug"] = json!("staff");
        let mut duplicate = v["diagnostics"][0].clone();
        duplicate["setting_key"] = json!("budgets.group.grp_99.enforcement");
        duplicate["status"] = json!("compliant");
        v["diagnostics"].as_array_mut().unwrap().push(duplicate);
        assert!(index(&Posture::parse(&v, "team").unwrap()).is_empty());
    }

    #[test]
    fn only_flagged_controls_match_exact_editor_keys_and_group_slugs() {
        let mut v = json!({"org_id":"team","as_of_ms":1,"etag":"v1",
            "profile":{"frameworks":["gdpr"],"custom_rules":{}},"diagnostics":[]});
        for (key, status, current) in [
            ("routing.managed_mode", "compliant", json!(true)),
            ("groups.ops.routing.managed_mode", "warning", json!(false)),
            (
                "budgets.group.g1.enforcement",
                "non_compliant",
                json!({"group_slug":"ops"}),
            ),
            (
                "mcps.api.v2.requires_approval_tools",
                "non_compliant",
                json!([]),
            ),
        ] {
            v["diagnostics"].as_array_mut().unwrap().push(json!({
                "setting_key":key,"status":status,"current_value":current,
                "required_value":true,"control_type":"technical","severity":"medium",
                "violated_frameworks":["GDPR Art. 32"],"framework_ids":["gdpr"],
                "clauses":["GDPR Art. 32"],"remediation_hint":"Review policy.","remediation_action":null
            }));
        }
        let rows = index(&Posture::parse(&v, "team").unwrap());
        assert_eq!(rows.len(), 3);
        assert!(!rows.contains_key("routing.managed_mode"));
        assert_eq!(rows["groups.ops.routing.managed_mode"].tone, "warn");
        let budget = &rows["budgets.group.ops.enforcement"];
        assert_eq!(budget.key, "budgets.group.g1.enforcement");
        assert_eq!(budget.tone, "danger");
        assert!(!rows.contains_key("budgets.user.ops.enforcement"));
        assert_eq!(
            rows["mcps.api.v2.requires_approval_tools"].hint,
            "Review policy."
        );
    }
}
