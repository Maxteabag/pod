//! Custom Host dashboards (`GET /dashboards`, `GET /dashboards/{id}`,
//! `POST /dashboards/{id}/action`, `DELETE /dashboards/{id}`).
//!
//! Supports both declarative native JSON specs (`kind == "native"`) and custom
//! HTML/CSS/JS dashboards (`kind == "html"`), matching `server-rs/crates/clarp-host/src/dashboards.rs`
//! and the iOS `ServerDashboard` contract.

use serde_json::Value;

use crate::json::{self, Object};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DashboardKind {
    #[default]
    Native,
    Html,
}

impl DashboardKind {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "html" | "web" => Self::Html,
            _ => Self::Native,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Html => "html",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Native => "Native",
            Self::Html => "HTML",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DashboardTone {
    #[default]
    Muted,
    Good,
    Warn,
    Bad,
    Accent,
}

impl DashboardTone {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "good" | "success" | "ok" | "green" => Self::Good,
            "warn" | "warning" | "caution" | "amber" => Self::Warn,
            "bad" | "error" | "danger" | "red" => Self::Bad,
            "accent" | "info" | "blue" => Self::Accent,
            _ => Self::Muted,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Muted => "muted",
            Self::Good => "good",
            Self::Warn => "warn",
            Self::Bad => "bad",
            Self::Accent => "accent",
        }
    }
}

/// Summary row returned by `GET /dashboards`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DashboardSummary {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub icon: String,
    pub kind: DashboardKind,
    pub order: i64,
    pub refresh_interval_sec: u64,
    pub updated_at: i64,
    pub has_command: bool,
    pub has_action_command: bool,
    pub badge_count: Option<u32>,
}

/// `GET /dashboards` response.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DashboardList {
    pub dashboards: Vec<DashboardSummary>,
    pub dir: String,
}

/// Action attached to a native dashboard button, hero, timeline, or list row.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NativeDashboardAction {
    pub kind: String,
    pub id: String,
    pub title: String,
    pub payload: Value,
    pub session: String,
    pub text: String,
    pub url: String,
    pub spec: Option<Box<NativeDashboardSpec>>,
}

impl NativeDashboardAction {
    /// Whether the action has what its kind needs. A menu leaves out one that would do nothing.
    pub fn is_complete(&self) -> bool {
        match self.kind.as_str() {
            "refresh" => true,
            "open_chat" => !self.session.is_empty(),
            "send_agent" => !self.session.is_empty() && !self.text.is_empty(),
            "open_url" => {
                let url = self.url.trim();
                url.starts_with("https://") || url.starts_with("http://")
            }
            "drill_down" => self.spec.is_some() || !self.id.is_empty(),
            kind => !kind.is_empty() || !self.id.is_empty(),
        }
    }
}

/// One pushed frame in a dashboard's recursive `drill_down` navigation stack.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DashboardDrillFrame {
    pub title: String,
    pub spec: Option<NativeDashboardSpec>,
    pub loading: bool,
    pub error: String,
    pub action_id: String,
    pub payload: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NativeDashboardHeader {
    pub title: String,
    pub subtitle: String,
    pub badge: String,
    pub badge_tone: DashboardTone,
    pub badge_count: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NativeMetric {
    pub label: String,
    pub value: String,
    pub delta: String,
    pub tone: DashboardTone,
    pub icon: String,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct NativeProgress {
    pub label: String,
    pub value: f64,
    pub max: f64,
    pub detail: String,
    pub tone: DashboardTone,
}

impl NativeProgress {
    pub fn ratio(&self) -> f64 {
        let denom = if self.max > 0.0 && self.max.is_finite() {
            self.max
        } else {
            100.0
        };
        let raw = if self.value.is_finite() {
            self.value / denom
        } else {
            0.0
        };
        raw.clamp(0.0, 1.0)
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct NativeChartPoint {
    pub label: String,
    pub value: f64,
    pub tone: DashboardTone,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct NativeListItem {
    pub title: String,
    pub subtitle: String,
    pub time: String,
    pub value: String,
    pub badge: String,
    pub tone: DashboardTone,
    pub icon: String,
    pub copyable: bool,
    pub action: Option<NativeDashboardAction>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NativePill {
    pub label: String,
    pub icon: String,
    pub tone: DashboardTone,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct NativeActionItem {
    pub label: String,
    pub icon: String,
    pub style: String,
    pub action: NativeDashboardAction,
}

impl NativeActionItem {
    pub fn is_destructive(&self) -> bool {
        self.style == "destructive"
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct NativeGroup {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub badge: String,
    pub tone: DashboardTone,
    pub blocks: Vec<NativeDashboardBlock>,
}

#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum NativeDashboardBlock {
    Header(NativeDashboardHeader),
    Hero {
        eyebrow: String,
        title: String,
        subtitle: String,
        badge: String,
        tone: DashboardTone,
        icon: String,
        primary_action: Option<NativeActionItem>,
        secondary_action: Option<NativeActionItem>,
    },
    Grid {
        columns: u8,
        blocks: Vec<NativeDashboardBlock>,
    },
    Disclosure {
        id: String,
        title: String,
        subtitle: String,
        badge: String,
        tone: DashboardTone,
        expanded: bool,
        blocks: Vec<NativeDashboardBlock>,
    },
    Group {
        kind: String,
        group: NativeGroup,
        expanded: bool,
        selected: String,
        items: Vec<NativeGroup>,
    },
    Filter {
        id: String,
        placeholder: String,
    },
    Code {
        title: String,
        language: String,
        code: String,
        max_lines: Option<u32>,
        copyable: bool,
    },
    Kv {
        title: String,
        items: Vec<NativeListItem>,
    },
    Input {
        id: String,
        label: String,
        placeholder: String,
        button_label: String,
        action_id: String,
        payload_key: String,
    },
    Text {
        kind: String,
        body: String,
    },
    Timeline {
        items: Vec<NativeListItem>,
    },
    Metrics {
        columns: u8,
        items: Vec<NativeMetric>,
    },
    Progress {
        items: Vec<NativeProgress>,
    },
    Chart {
        title: String,
        subtitle: String,
        unit: String,
        style: String,
        items: Vec<NativeChartPoint>,
    },
    List {
        items: Vec<NativeListItem>,
    },
    Pills {
        items: Vec<NativePill>,
    },
    Actions {
        items: Vec<NativeActionItem>,
    },
    Table {
        id: String,
        dense: bool,
        sortable: bool,
        filterable: bool,
        headers: Vec<String>,
        rows: Vec<Vec<String>>,
    },
    Card {
        title: String,
        body: String,
        icon: String,
        tone: DashboardTone,
    },
    Image {
        src: String,
        alt: String,
        caption: String,
        aspect_ratio: Option<f32>,
        height: Option<f32>,
        action: Option<NativeDashboardAction>,
    },
    Audio {
        src: String,
        title: String,
        subtitle: String,
        duration_sec: Option<f64>,
    },
    Video {
        src: String,
        poster: String,
        title: String,
        caption: String,
        aspect_ratio: Option<f32>,
    },
    Divider,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct NativeDashboardSection {
    pub title: String,
    pub subtitle: String,
    pub blocks: Vec<NativeDashboardBlock>,
}

/// Parsed native JSON dashboard spec (`header` + `sections` / top-level `blocks`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NativeDashboardSpec {
    pub header: Option<NativeDashboardHeader>,
    pub sections: Vec<NativeDashboardSection>,
    /// The dashboard's own entries in its page's "…" menu (`menu`, alias `menu_actions`).
    pub menu: Vec<NativeActionItem>,
}

impl NativeDashboardSpec {
    pub fn is_empty(&self) -> bool {
        self.header.is_none() && self.menu.is_empty() && self.sections.iter().all(|s| s.blocks.is_empty())
    }

    /// Resolves dashboard-relative `assets/...` paths in `image`, `audio`, and
    /// `video` blocks against `/dashboards/{dashboard_id}/assets/...`.
    pub fn resolve_dashboard_assets(&mut self, dashboard_id: &str) {
        if dashboard_id.trim().is_empty() {
            return;
        }
        for section in &mut self.sections {
            media::resolve_blocks_assets(&mut section.blocks, dashboard_id);
        }
    }
}

/// Full dashboard payload returned by `GET /dashboards/{id}`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DashboardDetail {
    pub summary: DashboardSummary,
    pub html: Option<String>,
    pub spec: Option<NativeDashboardSpec>,
    pub error: Option<String>,
    pub command: Option<String>,
    pub action_command: Option<String>,
}

impl DashboardDetail {
    pub fn badge_count(&self) -> Option<u32> {
        self.spec.as_ref().and_then(|s| s.header.as_ref()).and_then(|h| h.badge_count).or(self.summary.badge_count)
    }
}

/// Response returned by `POST /dashboards/{id}/action`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DashboardActionResult {
    pub ok: bool,
    pub action: String,
    pub message: String,
    pub stdout: String,
    pub stderr: String,
    pub refresh: bool,
    pub spec: Option<NativeDashboardSpec>,
}

pub(super) fn opt_string(obj: &Object, key: &str) -> Option<String> {
    obj.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

pub(super) fn scalar_string(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

pub(super) fn parse_badge_count(obj: &Object) -> Option<u32> {
    let count = |v: &Value| v.as_u64().and_then(|n| u32::try_from(n).ok()).or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()));
    obj.get("badge_count").and_then(count).or_else(|| obj.get("badge").and_then(count))
}

fn parse_summary_obj(obj: &Object) -> Option<DashboardSummary> {
    let id = json::string(obj, "id");
    if id.is_empty() {
        return None;
    }
    let title = json::string(obj, "title");
    let kind = DashboardKind::parse(&json::string(obj, "kind"));
    let icon = json::string(obj, "icon");
    Some(DashboardSummary {
        id: id.clone(),
        title: if title.is_empty() { id } else { title },
        subtitle: json::string(obj, "subtitle"),
        icon,
        kind,
        order: obj.get("order").and_then(Value::as_i64).unwrap_or(1000),
        refresh_interval_sec: obj.get("refresh_interval_sec").and_then(Value::as_u64).unwrap_or(0),
        updated_at: json::integer(obj, "updated_at"),
        has_command: json::truthy(obj.get("has_command")),
        has_action_command: json::truthy(obj.get("has_action_command")),
        badge_count: parse_badge_count(obj),
    })
}

/// Leniently parses `GET /dashboards`.
pub fn parse_list(object: &Object) -> DashboardList {
    let mut dashboards: Vec<DashboardSummary> = object
        .get("dashboards")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_object)
                .filter_map(parse_summary_obj)
                .collect()
        })
        .unwrap_or_default();
    dashboards.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.id.cmp(&b.id)));
    DashboardList {
        dashboards,
        dir: json::string(object, "dir"),
    }
}

/// Only Host-bound fields are renderable. The reusable definition and raw
/// instance parameters never participate in rendering or action dispatch.
#[derive(Debug, Clone, PartialEq)]
pub struct NativeArtifact {
    pub id: String,
    pub title: String,
    pub revision: u64,
    pub spec: NativeDashboardSpec,
    pub type_id: String,
    pub portable_digest: String,
    pub has_action_command: bool,
    pub has_command: bool,
    pub refresh_interval_sec: u64,
}

#[path = "dashboards_media.rs"]
mod media;
#[path = "dashboards_parse.rs"]
mod parse;
pub use parse::{native_artifact, native_payload, parse_native_spec};

/// Leniently parses `GET /dashboards/{id}`.
pub fn parse_detail(object: &Object) -> Option<DashboardDetail> {
    let summary = parse_summary_obj(object)?;
    let html = object
        .get("html")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let mut spec = object
        .get("desktop_layout")
        .and_then(parse_native_spec)
        .or_else(|| object.get("spec").and_then(parse::parse_desktop_spec))
        .or_else(|| object.get("render_spec").and_then(parse_native_spec));
    if let Some(s) = spec.as_mut() {
        // A separate desktop layout keeps the menu declared beside it.
        if s.menu.is_empty() {
            s.menu = object.get("spec").and_then(Value::as_object).map(parse::menu).unwrap_or_default();
        }
        s.resolve_dashboard_assets(&summary.id);
    }
    Some(DashboardDetail {
        summary,
        html,
        spec,
        error: opt_string(object, "error"),
        command: opt_string(object, "command"),
        action_command: opt_string(object, "action_command"),
    })
}

/// Leniently parses `POST /dashboards/{id}/action`.
pub fn parse_action_result(object: &Object) -> DashboardActionResult {
    let ok = object.get("ok").and_then(Value::as_bool).unwrap_or(true);
    let action = json::string(object, "action");
    let stdout = json::string(object, "stdout");
    let stderr = json::string(object, "stderr");
    let message = {
        let m = json::string(object, "message");
        if !m.is_empty() {
            m
        } else if ok && !stdout.is_empty() {
            stdout.clone()
        } else if !ok && !stderr.is_empty() {
            stderr.clone()
        } else {
            String::new()
        }
    };
    let spec = object.get("spec").and_then(parse_native_spec);
    DashboardActionResult {
        ok,
        action,
        message,
        stdout,
        stderr,
        refresh: json::truthy(object.get("refresh")),
        spec,
    }
}

#[path = "dashboard_preview.rs"]
mod preview;
pub use preview::html_text_preview;

#[cfg(test)]
#[path = "dashboards_tests.rs"]
mod tests;
