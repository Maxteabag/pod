//! Custom Host Dashboards state, active dashboard hydration, live refresh,
//! action dispatch (`POST /dashboards/{id}/action`), deletion (`DELETE /dashboards/{id}`),
//! and SSE live updates.

use std::collections::HashMap;

use clarp_core::dashboards::{
    self, DashboardDetail, DashboardDrillFrame, DashboardList, DashboardSummary,
    NativeDashboardSpec,
};
use clarp_core::json::Object;
use clarp_core::modules::ClarpModule;
use clarp_net::SseSignal;
use serde_json::{Value, json};

use crate::{Change, Engine};

#[derive(Default)]
pub(crate) struct Dashboards {
    list: DashboardList,
    badge_counts: HashMap<String, u32>,
    selected_id: String,
    active: Option<DashboardDetail>,
    drill_stacks: HashMap<String, Vec<DashboardDrillFrame>>,
    drill_generation: u64,
    list_loading: bool,
    detail_loading: bool,
    action_running: bool,
    error: String,
    toast: String,
    list_generation: u64,
    detail_generation: u64,
    loaded: bool,
    reload_nonce: u64,
    endpoint_host: String,
}

impl Dashboards {
    fn reset_for_host(&mut self, host: &str) {
        self.list = DashboardList::default();
        self.badge_counts.clear();
        self.selected_id.clear();
        self.active = None;
        self.drill_stacks.clear();
        self.drill_generation += 1;
        self.list_loading = false;
        self.detail_loading = false;
        self.action_running = false;
        self.error.clear();
        self.toast.clear();
        self.list_generation += 1;
        self.detail_generation += 1;
        self.loaded = false;
        self.endpoint_host = host.to_owned();
    }
}

impl Engine {
    // ---- queries ---------------------------------------------------------

    pub fn dashboards(&self) -> &[DashboardSummary] {
        &self.dashboards.list.dashboards
    }

    pub fn dashboard_badge_count(&self, id: &str) -> u32 {
        self.dashboards.badge_counts.get(id).copied().unwrap_or(0)
    }

    pub fn dashboards_dir(&self) -> &str {
        &self.dashboards.list.dir
    }

    pub fn selected_dashboard_id(&self) -> &str {
        &self.dashboards.selected_id
    }

    pub fn active_dashboard(&self) -> Option<&DashboardDetail> {
        self.dashboards.active.as_ref()
    }

    pub fn dashboard_drill_stack(&self) -> &[DashboardDrillFrame] {
        self.dashboards
            .drill_stacks
            .get(&self.dashboards.selected_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn dashboards_loading(&self) -> bool {
        self.dashboards.list_loading || self.dashboards.detail_loading
    }

    pub fn dashboard_detail_loading(&self) -> bool {
        self.dashboards.detail_loading
    }

    pub fn dashboard_action_running(&self) -> bool {
        self.dashboards.action_running
    }

    pub fn dashboards_error(&self) -> &str {
        &self.dashboards.error
    }

    pub fn dashboards_toast(&self) -> &str {
        &self.dashboards.toast
    }

    pub fn dashboards_reload_nonce(&self) -> u64 {
        self.dashboards.reload_nonce
    }

    // ---- commands --------------------------------------------------------

    pub fn load_dashboards(&mut self) {
        if !self.module_enabled(ClarpModule::Dashboards) {
            if self.dashboards.list_loading || self.dashboards.detail_loading || !self.dashboards.list.dashboards.is_empty() || !self.dashboards.error.is_empty() {
                let host = self.base_url.clone();
                self.dashboards.reset_for_host(&host);
                self.changes.push(Change::Dashboards);
            }
            return;
        }
        if self.dashboards.endpoint_host != self.base_url {
            let host = self.base_url.clone();
            self.dashboards.reset_for_host(&host);
        }
        self.dashboards.list_generation += 1;
        self.dashboards.list_loading = true;
        self.dashboards.error.clear();
        self.changes.push(Change::Dashboards);
        self.api
            .list_dashboards(&format!("dashboards-list:{}", self.dashboards.list_generation));
    }

    pub fn select_dashboard(&mut self, id: &str) {
        let id = id.trim();
        if id.is_empty() || !self.module_enabled(ClarpModule::Dashboards) {
            return;
        }
        let changed = self.dashboards.selected_id != id;
        self.dashboards.selected_id = id.to_owned();
        if changed {
            self.dashboards.active = None;
        }
        self.dashboards.detail_generation += 1;
        self.dashboards.detail_loading = true;
        self.dashboards.error.clear();
        self.changes.push(Change::Dashboards);
        self.api.get_dashboard(
            &format!("dashboards-detail:{}:{id}", self.dashboards.detail_generation),
            id,
        );
    }

    pub fn refresh_active_dashboard(&mut self) {
        let selected = self.dashboards.selected_id.clone();
        if selected.is_empty() {
            self.load_dashboards();
        } else {
            self.select_dashboard(&selected);
        }
    }

    pub fn run_dashboard_action(&mut self, id: &str, action: &str, payload: Value) {
        let (id, action) = (id.trim(), action.trim());
        if id.is_empty() || action.is_empty() || !self.module_enabled(ClarpModule::Dashboards) {
            return;
        }
        self.dashboards.action_running = true;
        self.dashboards.error.clear();
        self.changes.push(Change::Dashboards);
        self.api.run_dashboard_action(
            &format!("dashboards-action:{id}"),
            id,
            json!({ "action": action, "payload": payload }),
        );
    }

    pub fn push_dashboard_drill_inline(&mut self, title: &str, spec: NativeDashboardSpec) {
        let id = self.dashboards.selected_id.clone();
        if id.is_empty() {
            return;
        }
        self.dashboards.drill_generation += 1;
        let frame = DashboardDrillFrame {
            title: title.to_owned(),
            spec: Some(spec),
            loading: false,
            error: String::new(),
            action_id: String::new(),
            payload: Value::Null,
        };
        self.dashboards.drill_stacks.entry(id).or_default().push(frame);
        self.changes.push(Change::Dashboards);
    }

    pub fn push_dashboard_drill_action(&mut self, title: &str, action_id: &str, payload: Value) {
        let id = self.dashboards.selected_id.clone();
        let action_id = action_id.trim();
        if id.is_empty() || action_id.is_empty() || !self.module_enabled(ClarpModule::Dashboards) {
            return;
        }
        self.dashboards.drill_generation += 1;
        let generation = self.dashboards.drill_generation;
        let stack = self.dashboards.drill_stacks.entry(id.clone()).or_default();
        stack.push(DashboardDrillFrame {
            title: title.to_owned(),
            spec: None,
            loading: true,
            error: String::new(),
            action_id: action_id.to_owned(),
            payload: payload.clone(),
        });
        let depth = stack.len();
        self.dashboards.error.clear();
        self.changes.push(Change::Dashboards);
        self.api.run_dashboard_action(
            &format!("dashboards-drill:{generation}:{depth}:{id}"),
            &id,
            json!({ "action": action_id, "payload": payload }),
        );
    }

    pub fn pop_dashboard_drill(&mut self) -> bool {
        let id = self.dashboards.selected_id.clone();
        let popped = self
            .dashboards
            .drill_stacks
            .get_mut(&id)
            .and_then(Vec::pop)
            .is_some();
        if popped {
            self.dashboards.drill_generation += 1;
            self.changes.push(Change::Dashboards);
        }
        popped
    }

    pub fn jump_dashboard_drill(&mut self, level: usize) {
        let id = self.dashboards.selected_id.clone();
        if let Some(stack) = self.dashboards.drill_stacks.get_mut(&id)
            && level < stack.len()
        {
            stack.truncate(level);
            self.dashboards.drill_generation += 1;
            self.changes.push(Change::Dashboards);
        }
    }

    pub fn retry_dashboard_drill(&mut self) {
        if !self.module_enabled(ClarpModule::Dashboards) {
            return;
        }
        let id = self.dashboards.selected_id.clone();
        let Some(frame) = self
            .dashboards
            .drill_stacks
            .get_mut(&id)
            .and_then(|s| s.last_mut())
        else {
            return;
        };
        if frame.action_id.is_empty() {
            return;
        }
        frame.loading = true;
        frame.error.clear();
        let action_id = frame.action_id.clone();
        let payload = frame.payload.clone();
        let depth = self
            .dashboards
            .drill_stacks
            .get(&id)
            .map_or(0, Vec::len);
        self.dashboards.drill_generation += 1;
        let generation = self.dashboards.drill_generation;
        self.changes.push(Change::Dashboards);
        self.api.run_dashboard_action(
            &format!("dashboards-drill:{generation}:{depth}:{id}"),
            &id,
            json!({ "action": action_id, "payload": payload }),
        );
    }

    pub fn delete_dashboard(&mut self, id: &str) {
        let id = id.trim();
        if id.is_empty() || !self.module_enabled(ClarpModule::Dashboards) {
            return;
        }
        self.dashboards.action_running = true;
        self.dashboards.error.clear();
        self.changes.push(Change::Dashboards);
        self.api
            .delete_dashboard(&format!("dashboards-delete:{id}"), id);
    }

    pub fn clear_dashboards_toast(&mut self) {
        if !self.dashboards.toast.is_empty() {
            self.dashboards.toast.clear();
            self.changes.push(Change::Dashboards);
        }
    }

    pub fn set_dashboards_toast(&mut self, text: &str) {
        self.dashboards.toast = text.to_owned();
        self.changes.push(Change::Dashboards);
    }

    // ---- replies & SSE ---------------------------------------------------

    pub(crate) fn dashboards_json(&mut self, tag: &str, object: &Object) -> bool {
        if let Some(generation) = tag.strip_prefix("dashboards-list:") {
            if generation.parse::<u64>().ok() != Some(self.dashboards.list_generation) {
                return true;
            }
            let list = dashboards::parse_list(object);
            self.dashboards
                .badge_counts
                .retain(|id, _| list.dashboards.iter().any(|d| d.id == *id));
            for dash in &list.dashboards {
                if let Some(count) = dash.badge_count {
                    if count > 0 {
                        self.dashboards.badge_counts.insert(dash.id.clone(), count);
                    } else {
                        self.dashboards.badge_counts.remove(&dash.id);
                    }
                }
            }
            let selected = self.dashboards.selected_id.clone();
            let still_exists = !selected.is_empty()
                && list.dashboards.iter().any(|d| d.id == selected);
            let first = list.dashboards.first().map(|d| d.id.clone());
            self.dashboards.list = list;
            self.dashboards.list_loading = false;
            self.dashboards.loaded = true;
            self.dashboards.error.clear();
            self.changes.push(Change::Dashboards);

            if !still_exists {
                match first {
                    Some(first_id) => self.select_dashboard(&first_id),
                    None => {
                        self.dashboards.selected_id.clear();
                        self.dashboards.active = None;
                        self.dashboards.detail_loading = false;
                    }
                }
            } else if !self.dashboards.detail_loading
                && self.dashboards.active.as_ref().map(|d| d.summary.id.as_str())
                    != Some(selected.as_str())
            {
                self.select_dashboard(&selected);
            }
            return true;
        }
        if let Some(rest) = tag.strip_prefix("dashboards-detail:") {
            let (generation, id) = rest.split_once(':').unwrap_or((rest, ""));
            if generation.parse::<u64>().ok() != Some(self.dashboards.detail_generation)
                || id != self.dashboards.selected_id
            {
                return true;
            }
            let parsed = dashboards::parse_detail(object);
            if let Some(count) = parsed.as_ref().and_then(DashboardDetail::badge_count).filter(|&n| n > 0) {
                self.dashboards.badge_counts.insert(id.to_owned(), count);
            } else {
                self.dashboards.badge_counts.remove(id);
            }
            self.dashboards.active = parsed;
            self.dashboards.detail_loading = false;
            self.dashboards.reload_nonce += 1;
            self.dashboards.error.clear();
            self.changes.push(Change::Dashboards);
            return true;
        }
        if let Some(rest) = tag.strip_prefix("dashboards-drill:") {
            let mut parts = rest.splitn(3, ':');
            let generation = parts.next().and_then(|s| s.parse::<u64>().ok());
            let depth = parts.next().and_then(|s| s.parse::<usize>().ok());
            let id = parts.next().unwrap_or("");
            if generation != Some(self.dashboards.drill_generation)
                || id != self.dashboards.selected_id
            {
                return true;
            }
            let res = dashboards::parse_action_result(object);
            if let Some(stack) = self.dashboards.drill_stacks.get_mut(id)
                && depth == Some(stack.len())
                && let Some(frame) = stack.last_mut()
            {
                frame.loading = false;
                if res.ok
                    && let Some(mut spec) = res.spec
                {
                    spec.resolve_dashboard_assets(id);
                    frame.spec = Some(spec);
                    frame.error.clear();
                    if !res.message.is_empty() {
                        self.dashboards.toast = res.message;
                    }
                } else {
                    frame.error = if !res.message.is_empty() {
                        res.message
                    } else if !res.stderr.is_empty() {
                        res.stderr
                    } else {
                        // i18n: Dashboards, a button that opens details brought back nothing to show
                        clarp_core::tr!("This could not be opened. Try again.")
                    };
                }
            }
            self.changes.push(Change::Dashboards);
            return true;
        }
        if let Some(id) = tag.strip_prefix("dashboards-action:") {
            let res = dashboards::parse_action_result(object);
            self.dashboards.action_running = false;
            if !res.message.is_empty() {
                self.dashboards.toast = res.message;
            } else if res.ok {
                // i18n: Dashboards, short confirmation after a button on a dashboard did its work
                self.dashboards.toast = clarp_core::tr!("Done.");
            } else {
                // i18n: Dashboards, a button on a dashboard did not work and gave no reason
                self.dashboards.error = clarp_core::tr!("This could not be done. Try again.");
            }
            self.changes.push(Change::Dashboards);
            if res.refresh && self.dashboards.selected_id == id {
                self.select_dashboard(id);
            }
            return true;
        }
        if let Some(id) = tag.strip_prefix("dashboards-delete:") {
            self.dashboards.action_running = false;
            if self.dashboards.selected_id == id {
                self.dashboards.selected_id.clear();
                self.dashboards.active = None;
            }
            // i18n: Dashboards, confirmation after deleting one
            self.dashboards.toast = clarp_core::tr!("Dashboard deleted");
            self.changes.push(Change::Dashboards);
            self.load_dashboards();
            return true;
        }
        false
    }

    pub(crate) fn dashboards_failure(&mut self, tag: &str, status: u16, detail: &str) -> bool {
        if let Some(generation) = tag.strip_prefix("dashboards-list:") {
            if generation.parse::<u64>().ok() != Some(self.dashboards.list_generation) {
                return true;
            }
            self.dashboards.list_loading = false;
            self.dashboards.error = clarp_core::failure_text::list(detail, status);
            self.changes.push(Change::Dashboards);
            return true;
        }
        if let Some(rest) = tag.strip_prefix("dashboards-detail:") {
            let (generation, _) = rest.split_once(':').unwrap_or((rest, ""));
            if generation.parse::<u64>().ok() != Some(self.dashboards.detail_generation) {
                return true;
            }
            self.dashboards.detail_loading = false;
            self.dashboards.error = detail.to_owned();
            self.changes.push(Change::Dashboards);
            return true;
        }
        if let Some(rest) = tag.strip_prefix("dashboards-drill:") {
            let mut parts = rest.splitn(3, ':');
            let generation = parts.next().and_then(|s| s.parse::<u64>().ok());
            let depth = parts.next().and_then(|s| s.parse::<usize>().ok());
            let id = parts.next().unwrap_or("");
            if generation == Some(self.dashboards.drill_generation)
                && id == self.dashboards.selected_id
                && let Some(stack) = self.dashboards.drill_stacks.get_mut(id)
                && depth == Some(stack.len())
                && let Some(frame) = stack.last_mut()
            {
                frame.loading = false;
                frame.error = detail.to_owned();
                self.changes.push(Change::Dashboards);
            }
            return true;
        }
        if tag.starts_with("dashboards-action:") || tag.starts_with("dashboards-delete:") {
            self.dashboards.action_running = false;
            self.dashboards.error = detail.to_owned();
            self.changes.push(Change::Dashboards);
            return true;
        }
        false
    }

    pub(crate) fn dashboards_sse(&mut self, signal: &SseSignal) {
        if !self.active_sse_event_kinds().contains("dashboard-updated") {
            return;
        }
        match signal {
            SseSignal::Connected(true) => {
                if self.dashboards.endpoint_host != self.base_url {
                    let host = self.base_url.clone();
                    self.dashboards.reset_for_host(&host);
                    self.changes.push(Change::Dashboards);
                } else if self.dashboards.loaded && !self.dashboards.list_loading {
                    self.load_dashboards();
                }
            }
            SseSignal::Event(event) => {
                let kind = event.get("type").and_then(Value::as_str).unwrap_or("");
                if matches!(kind, "dashboards-updated" | "dashboard-updated")
                    && self.dashboards.loaded
                    && !self.dashboards.list_loading
                {
                    let target = event
                        .get("id")
                        .or_else(|| event.get("dashboard_id"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if !target.is_empty() && target == self.dashboards.selected_id {
                        self.select_dashboard(target);
                    } else {
                        self.load_dashboards();
                    }
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clarp_core::settings::Settings;
    use crate::Config;

    fn test_engine() -> Engine {
        Engine::new(
            Config {
                base_url: "http://127.0.0.1:1".into(),
                token: String::new(),
                settings: Settings::in_memory(),
                workspace_store: None,
                keyring: false,
                transcript_cache: None,
                form_events: None,
            },
            || {},
        )
        .expect("engine")
    }

    #[test]
    fn dashboards_list_auto_selects_and_hydrates_detail_and_actions() {
        let mut engine = test_engine();
        engine.dashboards.list_generation = 1;
        let list_reply = json!({
            "dir": "/data/dashboards",
            "dashboards": [
                {"id": "fleet-health", "title": "Fleet Health", "kind": "native", "order": 10},
                {"id": "focus-timer", "title": "Focus Timer", "kind": "html", "order": 20}
            ]
        });
        assert!(engine.dashboards_json("dashboards-list:1", list_reply.as_object().unwrap()));
        assert_eq!(engine.dashboards().len(), 2);
        assert_eq!(engine.selected_dashboard_id(), "fleet-health");
        assert!(engine.dashboard_detail_loading());

        let detail_gen = engine.dashboards.detail_generation;
        let detail_reply = json!({
            "id": "fleet-health",
            "title": "Fleet Health",
            "kind": "native",
            "spec": {
                "header": {"title": "Fleet Health", "badge": "OK", "badge_tone": "good", "badge_count": 3},
                "sections": [{"title": "Metrics", "blocks": [{"type": "metrics", "items": [{"label": "CPU", "value": "12%"}]}]}]
            }
        });
        assert!(engine.dashboards_json(
            &format!("dashboards-detail:{detail_gen}:fleet-health"),
            detail_reply.as_object().unwrap()
        ));
        assert!(!engine.dashboard_detail_loading());
        assert_eq!(engine.dashboard_badge_count("fleet-health"), 3);
        assert_eq!(
            engine.active_dashboard().map(|d| d.summary.title.as_str()),
            Some("Fleet Health")
        );

        let action_reply = json!({
            "ok": true,
            "action": "check",
            "message": "Checked OK",
            "refresh": false
        });
        assert!(engine.dashboards_json(
            "dashboards-action:fleet-health",
            action_reply.as_object().unwrap()
        ));
        assert_eq!(engine.dashboards_toast(), "Checked OK");
    }

    #[test]
    fn drill_down_supports_inline_on_demand_and_breadcrumb_pop() {
        let mut engine = test_engine();
        engine.dashboards.selected_id = "pulse".into();

        // 1. Inline drill-down pushes immediately
        let inline_spec = dashboards::parse_native_spec(&json!({
            "header": {"title": "Casual Lab"},
            "blocks": [{"type": "card", "body": "Lab details"}]
        }))
        .unwrap();
        engine.push_dashboard_drill_inline("Casual Lab", inline_spec);
        assert_eq!(engine.dashboard_drill_stack().len(), 1);
        assert!(!engine.dashboard_drill_stack()[0].loading);
        assert!(engine.dashboard_drill_stack()[0].spec.is_some());

        // 2. On-demand action drill-down pushes loading frame and hydrates on reply
        engine.push_dashboard_drill_action("S09", "inspect_s09", json!({"run": "S09"}));
        assert_eq!(engine.dashboard_drill_stack().len(), 2);
        assert!(engine.dashboard_drill_stack()[1].loading);
        let generation = engine.dashboards.drill_generation;
        let reply = json!({
            "ok": true,
            "action": "inspect_s09",
            "spec": {"header": {"title": "S09"}, "blocks": [{"type": "card", "body": "Run S09 green"}]},
            "refresh": false
        });
        assert!(engine.dashboards_json(
            &format!("dashboards-drill:{generation}:2:pulse"),
            reply.as_object().unwrap()
        ));
        assert!(!engine.dashboard_drill_stack()[1].loading);
        assert_eq!(
            engine.dashboard_drill_stack()[1]
                .spec
                .as_ref()
                .and_then(|s| s.header.as_ref())
                .map(|h| h.title.as_str()),
            Some("S09")
        );

        // 3. Pop one level and jump to root
        assert!(engine.pop_dashboard_drill());
        assert_eq!(engine.dashboard_drill_stack().len(), 1);
        engine.jump_dashboard_drill(0);
        assert!(engine.dashboard_drill_stack().is_empty());
    }
}
