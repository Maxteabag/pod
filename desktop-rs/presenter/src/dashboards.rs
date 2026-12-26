//! Pure headless presenter for Native & HTML Dashboards projection, formatting,
//! and loopback JS bridge injection.

use clarp_core::dashboards::{
    self, DashboardKind, NativeActionItem, NativeDashboardAction, NativeDashboardBlock,
    NativeDashboardSpec,
};

use crate::ports::DashboardsDataPort;

mod native;
pub use native::{NativeState, project_with_state, suggested_type_id};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DashMetricTileVm {
    pub label: String,
    pub value: String,
    pub delta: String,
    pub tone: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DashProgressRowVm {
    pub label: String,
    pub detail: String,
    pub ratio: f32,
    pub percent_label: String,
    pub tone: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DashChartBarVm {
    pub label: String,
    pub value_label: String,
    pub ratio: f32,
    pub tone: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DashListRowVm {
    pub title: String,
    pub subtitle: String,
    pub time: String,
    pub value: String,
    pub badge: String,
    pub tone: String,
    pub copyable: bool,
    pub action_index: i32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DashChoiceVm {
    pub key: String,
    pub label: String,
    pub badge: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DashPillItemVm {
    pub label: String,
    pub tone: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DashActionButtonVm {
    pub label: String,
    pub style: String,
    pub action_index: i32,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DashBlockVm {
    pub key: String,
    pub lanes: Vec<Vec<DashBlockVm>>,
    pub filter: String,
    pub dense: bool,
    pub sortable: bool,
    pub filterable: bool,
    pub sort_column: Option<usize>,
    pub descending: bool,
    pub selected_row: Option<usize>,
    pub total: usize,
    pub choices: Vec<DashChoiceVm>,
    pub active: String,
    pub style: String,
    pub kind: String,
    pub eyebrow: String,
    pub title: String,
    pub subtitle: String,
    pub body: String,
    pub badge: String,
    pub badge_count: i32,
    pub tone: String,
    pub language: String,
    pub unit: String,
    pub copyable: bool,
    pub max_lines: i32,
    pub label: String,
    pub placeholder: String,
    pub button_label: String,
    pub action_id: String,
    pub payload_key: String,
    pub columns: i32,
    pub metrics: Vec<DashMetricTileVm>,
    pub progress: Vec<DashProgressRowVm>,
    pub bars: Vec<DashChartBarVm>,
    pub rows: Vec<DashListRowVm>,
    pub pills: Vec<DashPillItemVm>,
    pub actions: Vec<DashActionButtonVm>,
    pub table_headers: Vec<String>,
    pub table_rows: Vec<Vec<String>>,
    pub media_src: String,
    pub media_poster: String,
    pub media_alt: String,
    pub media_caption: String,
    pub media_aspect: f32,
    pub media_height: f32,
    pub media_duration_label: String,
    pub media_duration_ms: i64,
    pub action_index: i32,
}

impl DashBlockVm {
    pub fn empty(kind: &str) -> Self {
        Self {
            kind: kind.to_owned(),
            tone: "muted".to_owned(),
            badge_count: -1,
            columns: 2,
            action_index: -1,
            ..Self::default()
        }
    }
}

/// The briefings Pulse Lab writes. They carry the lab's flask, whatever symbol
/// the Host gives each one.
const PULSE_LAB: &[&str] = &["pulse-briefing", "dynamic-pulse", "fluid-pulse", "fantasy-pulse"];

/// Maps a Host dashboard's id and SF Symbol `icon` name to a desktop `RailIcon`
/// key. A symbol that names nothing, such as sparkles, gets the dashboard mark.
pub fn rail_icon_key(id: &str, sf_symbol: &str) -> &'static str {
    if PULSE_LAB.contains(&id) {
        return "flask";
    }
    let s = sf_symbol.trim().to_ascii_lowercase();
    match s.as_str() {
        "waveform.path.ecg"
        | "waveform.path.ecg.rectangle"
        | "heart.text.square"
        | "pulse"
        | "activity" => "pulse",
        "bolt" | "bolt.fill" | "bolt.circle" | "bolt.circle.fill" | "zap" => "summon",
        "heart" | "heart.fill" | "heart.circle" => "heart",
        "star" | "star.fill" | "star.circle" => "star",
        "flask" | "flask.fill" => "flask",
        "puzzlepiece" | "puzzlepiece.extension" | "puzzlepiece.extension.fill" => "skills",
        "cpu" | "cpu.fill" => "model",
        "waveform" => "oracle",
        "square.and.pencil" => "new",
        "list.bullet.rectangle" | "list.bullet.rectangle.fill" => "list",
        "terminal" | "terminal.fill" | "apple.terminal" => "terminal",
        "clock" | "clock.fill" | "timer" | "stopwatch" | "hourglass" => "working",
        "folder" | "folder.fill" => "explorer",
        "tray" | "archivebox" => "archive",
        "doc" | "doc.text" | "doc.text.fill" | "newspaper" | "newspaper.fill" | "book" => {
            "document"
        }
        "bell" | "bell.fill" | "exclamationmark.triangle" | "shield" | "shield.fill" => "warning",
        "person.2" | "person.2.fill" | "person.3" | "building.2" => "organization",
        "bubble.left" | "bubble.left.fill" | "message" | "message.fill" => "chats",
        "mic" | "mic.fill" | "waveform.and.mic" => "recordings",
        "phone" | "phone.fill" => "calls",
        "diamond" | "diamond.fill" | "target" | "flag" | "flag.fill" => "goals",
        _ => "dashboards",
    }
}

pub fn format_refresh_label(secs: u64) -> String {
    if secs < 5 {
        String::new()
    } else if secs.is_multiple_of(60) {
        // i18n: Dashboards, how often the open dashboard updates; the value is a number of minutes
        clarp_core::tr!("Every {}m", secs / 60)
    } else {
        // i18n: Dashboards, how often the open dashboard updates; the value is a number of seconds
        clarp_core::tr!("Every {}s", secs)
    }
}

pub fn format_number(val: f64) -> String {
    if !val.is_finite() {
        return "0".to_owned();
    }
    if (val - val.round()).abs() < 1e-6 {
        format!("{}", val.round() as i64)
    } else {
        format!("{val:.1}")
    }
}

/// Projects a [`NativeDashboardSpec`] into toolkit-free [`DashBlockVm`] blocks
/// and an indexed action table.
pub fn project_native_blocks(
    spec: &NativeDashboardSpec,
) -> (Vec<DashBlockVm>, Vec<NativeDashboardAction>) {
    project_with_state(spec, &NativeState::default())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DashboardListItemVm {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub kind: String,
    pub selected: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DashboardSurfaceVm {
    pub dashboards: Vec<DashboardListItemVm>,
    pub selected_id: String,
    pub loading: bool,
    pub detail_loading: bool,
    pub action_running: bool,
    pub error: String,
    pub toast: String,
    pub confirm_delete: bool,
    pub active_title: String,
    pub active_subtitle: String,
    pub active_kind: String,
    pub active_has_header: bool,
    pub active_badge: String,
    pub active_badge_tone: String,
    pub active_badge_count: i32,
    pub active_refresh_label: String,
    pub active_error: String,
    pub html_has_content: bool,
    pub html_preview: String,
    pub html_length_label: String,
    pub blocks: Vec<DashBlockVm>,
    pub actions: Vec<NativeDashboardAction>,
    /// The open page's own menu entries, those that destroy something last.
    pub menu: Vec<NativeActionItem>,
    pub auto_refresh_id: String,
    pub auto_refresh_sec: u64,
    pub breadcrumbs: Vec<String>,
    pub drill_depth: usize,
    pub drill_loading: bool,
    pub drill_error: String,
    pub drill_can_retry: bool,
}

pub fn format_html_length(bytes: usize) -> String {
    format!(
        "{} KB",
        crate::artifact_panel::one_decimal(bytes as f64 / 1024.0)
    )
}

/// Projects the full Dashboards surface state from a [`DashboardsDataPort`].
pub fn project_surface(
    port: &dyn DashboardsDataPort,
    confirm_delete: bool,
) -> DashboardSurfaceVm {
    project_surface_with_state(port, confirm_delete, &NativeState::default())
}

pub fn project_surface_with_state(
    port: &dyn DashboardsDataPort,
    confirm_delete: bool,
    state: &NativeState,
) -> DashboardSurfaceVm {
    let selected_id = port.selected_dashboard_id().to_owned();
    let list_rows: Vec<DashboardListItemVm> = port
        .dashboards()
        .iter()
        .map(|d| DashboardListItemVm {
            id: d.id.clone(),
            title: d.title.clone(),
            subtitle: d.subtitle.clone(),
            kind: d.kind.as_str().to_owned(),
            selected: d.id == selected_id,
        })
        .collect();

    if let Some(active) = port.active_dashboard() {
        let root_header = active.spec.as_ref().and_then(|s| s.header.as_ref());
        let root_title = root_header
            .filter(|h| !h.title.is_empty())
            .map(|h| h.title.as_str())
            .unwrap_or(&active.summary.title)
            .to_owned();
        let drill_stack = port.dashboard_drill_stack();
        let drill_depth = drill_stack.len();
        let breadcrumbs = if drill_depth > 0 {
            let mut crumbs = Vec::with_capacity(drill_depth + 1);
            crumbs.push(root_title.clone());
            for frame in drill_stack {
                crumbs.push(frame.title.clone());
            }
            crumbs
        } else {
            Vec::new()
        };
        let top_frame = drill_stack.last();
        let drill_loading = top_frame.is_some_and(|f| f.loading);
        let drill_error = top_frame.map_or("", |f| f.error.as_str()).to_owned();
        let drill_can_retry = top_frame.is_some_and(|f| !f.action_id.is_empty());

        let header = top_frame
            .and_then(|f| f.spec.as_ref())
            .and_then(|s| s.header.as_ref())
            .or(if top_frame.is_some() { None } else { root_header });
        let active_title = header
            .filter(|h| !h.title.is_empty())
            .map(|h| h.title.as_str())
            .or_else(|| top_frame.map(|f| f.title.as_str()).filter(|s| !s.is_empty()))
            .unwrap_or(&active.summary.title)
            .to_owned();
        let active_subtitle = header
            .filter(|h| !h.subtitle.is_empty())
            .map(|h| h.subtitle.as_str())
            .unwrap_or(if top_frame.is_some() {
                ""
            } else {
                &active.summary.subtitle
            })
            .to_owned();

        let (html_has_content, html_preview, html_length_label, blocks, actions) =
            if let Some(frame) = top_frame {
                if let Some(spec) = &frame.spec {
                    let (blocks, actions) = project_with_state(spec, state);
                    (false, String::new(), String::new(), blocks, actions)
                } else {
                    (false, String::new(), String::new(), Vec::new(), Vec::new())
                }
            } else if active.summary.kind == DashboardKind::Html {
                if let Some(html) = active.html.as_deref() {
                    (
                        true,
                        dashboards::html_text_preview(html, 600),
                        format_html_length(html.len()),
                        Vec::new(),
                        Vec::new(),
                    )
                } else {
                    (false, String::new(), String::new(), Vec::new(), Vec::new())
                }
            } else if let Some(spec) = &active.spec {
                let (blocks, actions) = project_with_state(spec, state);
                (false, String::new(), String::new(), blocks, actions)
            } else {
                (false, String::new(), String::new(), Vec::new(), Vec::new())
            };

        let mut menu = match top_frame {
            Some(frame) => frame.spec.as_ref(),
            None => active.spec.as_ref(),
        }
        .map_or_else(Vec::new, |s| s.menu.clone());
        menu.sort_by_key(NativeActionItem::is_destructive);

        DashboardSurfaceVm {
            dashboards: list_rows,
            auto_refresh_id: selected_id.clone(),
            auto_refresh_sec: if drill_depth > 0 {
                0
            } else {
                active.summary.refresh_interval_sec
            },
            selected_id,
            loading: port.dashboards_loading(),
            detail_loading: port.dashboard_detail_loading(),
            action_running: port.dashboard_action_running(),
            error: port.dashboards_error().to_owned(),
            toast: port.dashboards_toast().to_owned(),
            confirm_delete,
            active_title,
            active_subtitle,
            active_kind: active.summary.kind.as_str().to_owned(),
            active_has_header: header.is_some(),
            active_badge: header.map_or("", |h| h.badge.as_str()).to_owned(),
            active_badge_tone: header.map_or("muted", |h| h.badge_tone.as_str()).to_owned(),
            active_badge_count: header
                .and_then(|h| h.badge_count)
                .map_or(-1, |c| c.min(i32::MAX as u32) as i32),
            active_refresh_label: format_refresh_label(active.summary.refresh_interval_sec),
            active_error: active.error.clone().unwrap_or_default(),
            html_has_content,
            html_preview,
            html_length_label,
            blocks,
            actions,
            menu,
            breadcrumbs,
            drill_depth,
            drill_loading,
            drill_error,
            drill_can_retry,
        }
    } else {
        let fallback = port.dashboards().iter().find(|d| d.id == selected_id);
        DashboardSurfaceVm {
            dashboards: list_rows,
            selected_id,
            loading: port.dashboards_loading(),
            detail_loading: port.dashboard_detail_loading(),
            action_running: port.dashboard_action_running(),
            error: port.dashboards_error().to_owned(),
            toast: port.dashboards_toast().to_owned(),
            confirm_delete,
            active_title: fallback.map_or("", |d| d.title.as_str()).to_owned(),
            active_subtitle: fallback.map_or("", |d| d.subtitle.as_str()).to_owned(),
            active_kind: fallback.map_or("native", |d| d.kind.as_str()).to_owned(),
            active_has_header: false,
            active_badge: String::new(),
            active_badge_tone: "muted".to_owned(),
            active_badge_count: -1,
            active_refresh_label: String::new(),
            active_error: String::new(),
            html_has_content: false,
            html_preview: String::new(),
            html_length_label: String::new(),
            blocks: Vec::new(),
            actions: Vec::new(),
            menu: Vec::new(),
            auto_refresh_id: String::new(),
            auto_refresh_sec: 0,
            breadcrumbs: Vec::new(),
            drill_depth: 0,
            drill_loading: false,
            drill_error: String::new(),
            drill_can_retry: false,
        }
    }
}

/// Strict Content-Security-Policy for served HTML dashboards on the desktop loopback bridge.
// ui-text: allow (HTTP Content-Security-Policy header value, not drawn UI text)
pub const DASHBOARD_CSP: &str = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; connect-src 'self'; frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

/// Validates loopback `Host` header against DNS rebinding for served HTML dashboards.
/// Missing or mismatched `Host` headers are rejected.
pub fn is_allowed_loopback_host(host: Option<&str>, port: u16) -> bool {
    host.is_some_and(|h| h == format!("127.0.0.1:{port}"))
}

/// Validates `Origin` header on state-changing `POST` requests to the loopback dashboard bridge.
pub fn is_allowed_loopback_origin(origin: Option<&str>, port: u16) -> bool {
    origin.is_some_and(|o| o == format!("http://127.0.0.1:{port}"))
}

/// Validates `Content-Type` header on `POST` requests to the loopback dashboard bridge.
pub fn is_json_content_type(content_type: Option<&str>) -> bool {
    let Some(raw) = content_type else { return false };
    let media_type = raw.split(';').next().unwrap_or("").trim();
    media_type.eq_ignore_ascii_case("application/json")
}

/// Validates the per-dashboard bridge token header on `POST` requests.
pub fn is_valid_bridge_token(header: Option<&str>, expected: &str) -> bool {
    !expected.is_empty() && header.is_some_and(|h| h == expected)
}

/// Injects the `window.clarpDashboard` JS bridge script into a served HTML page.
pub fn inject_bridge_script(html: &str, token: &str) -> String {
    let (offset, script) = dashboard_bridge(html, token);
    let (before, after) = html.split_at(offset);
    [before, &script, after].concat()
}

/// The bridge goes just after the first head tag, or before a fragment.
/// Keep the script separate so the loopback server can send borrowed slices.
pub fn dashboard_bridge(html: &str, token: &str) -> (usize, String) {
    let script = format!(
        // ui-text: allow (injected dashboard JS bridge script, not drawn UI text)
        r#"<script>
(function(){{
  const base = "/dashboard/{token}";
  const bridgeToken = "{token}";
  async function post(ep, body) {{
    const res = await fetch(base + ep, {{
      method: "POST",
      headers: {{
        "Content-Type": "application/json",
        "X-Pod-Dashboard-Token": bridgeToken
      }},
      body: JSON.stringify(body || {{}})
    }});
    if (!res.ok) throw new Error("HTTP " + res.status);
    return res.json();
  }}
  window.clarpDashboard = {{
    refresh: () => post("/refresh", {{}}).catch(() => {{}}),
    haptic: () => {{}},
    openChat: (session) => post("/open-chat", {{ session: String(session || "") }}).catch(() => {{}}),
    sendToAgent: (session, text) => post("/send-agent", {{ session: String(session || ""), text: String(text || "") }}).catch(() => {{}}),
    action: (actionId, payload) => post("/action", {{ action: String(actionId || ""), payload: payload || {{}} }})
  }};
}})();
</script>"#
    );
    // A dashboard can carry megabytes of inline data after the header.
    // Find the first exact head tag without copying or lowercasing the body.
    let bytes = html.as_bytes();
    let mut position = None;
    for (n, (at, _)) in html.match_indices('<').enumerate() {
        if bytes[at..].get(..6).is_some_and(|s| s.eq_ignore_ascii_case(b"<head>")) {
            position = Some(at);
            break;
        }
        // A fragment may contain thousands of tags without a header.
        // Keep the bulk search for those and for unusually late headers.
        if n == 7 {
            position = html[at..].to_ascii_lowercase().find("<head>").map(|i| at + i);
            break;
        }
    }
    (position.map_or(0, |pos| pos + 6), script)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clarp_core::dashboards::{
        DashboardDetail, DashboardSummary, DashboardTone, NativeDashboardHeader,
        NativeDashboardSection,
    };

    struct FakeDashboardsPort {
        list: Vec<DashboardSummary>,
        selected: String,
        active: Option<DashboardDetail>,
        error: String,
        toast: String,
    }

    impl DashboardsDataPort for FakeDashboardsPort {
        fn dashboards(&self) -> &[DashboardSummary] { &self.list }
        fn selected_dashboard_id(&self) -> &str { &self.selected }
        fn active_dashboard(&self) -> Option<&DashboardDetail> { self.active.as_ref() }
        fn dashboards_loading(&self) -> bool { false }
        fn dashboard_detail_loading(&self) -> bool { false }
        fn dashboard_action_running(&self) -> bool { false }
        fn dashboards_error(&self) -> &str { &self.error }
        fn dashboards_toast(&self) -> &str { &self.toast }
        fn dashboards_dir(&self) -> &str { "~/.clarp/dashboards" }
    }

    fn summary(id: &str, kind: DashboardKind, refresh: u64) -> DashboardSummary {
        DashboardSummary {
            id: id.into(),
            title: format!("Title {id}"),
            subtitle: "Sub".into(),
            kind,
            has_command: true,
            refresh_interval_sec: refresh,
            ..DashboardSummary::default()
        }
    }

    #[test]
    fn format_refresh_label_and_number_handle_edge_values() {
        assert_eq!(format_refresh_label(0), "");
        assert_eq!(format_refresh_label(4), "");
        assert_eq!(format_refresh_label(15), "Every 15s");
        assert_eq!(format_refresh_label(120), "Every 2m");
        assert_eq!(format_refresh_label(90), "Every 90s");
        assert_eq!(format_number(42.0), "42");
        assert_eq!(format_number(3.25), "3.2");
        assert_eq!(format_number(f64::NAN), "0");
    }

    #[test]
    fn project_surface_prefers_native_header_and_projects_blocks() {
        let sum = summary("ops", DashboardKind::Native, 60);
        let detail = DashboardDetail {
            summary: sum.clone(),
            spec: Some(NativeDashboardSpec {
                header: Some(NativeDashboardHeader {
                    title: "Live Ops".into(),
                    subtitle: "Cluster".into(),
                    badge: "OK".into(),
                    badge_tone: DashboardTone::Good,
                    badge_count: Some(4),
                }),
                sections: vec![NativeDashboardSection {
                    title: "Health".into(),
                    subtitle: String::new(),
                    blocks: vec![NativeDashboardBlock::Divider],
                }],
                menu: ["destructive", "secondary"]
                    .map(|style| NativeActionItem { label: style.into(), style: style.into(), ..Default::default() })
                    .into(),
            }),
            ..DashboardDetail::default()
        };
        let port = FakeDashboardsPort {
            list: vec![sum],
            selected: "ops".into(),
            active: Some(detail),
            error: String::new(),
            toast: "Refreshed".into(),
        };
        let vm = project_surface(&port, true);
        assert_eq!(vm.active_title, "Live Ops");
        assert_eq!(vm.active_badge, "OK");
        assert_eq!(vm.active_badge_count, 4);
        assert_eq!(vm.active_refresh_label, "Every 1m");
        assert_eq!(vm.blocks.len(), 2);
        assert!(vm.confirm_delete);
        assert_eq!(vm.menu.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(), ["secondary", "destructive"]);
        assert_eq!(vm.auto_refresh_sec, 60);
    }

    #[test]
    fn project_surface_handles_html_and_unloaded_fallback() {
        let sum = summary("web", DashboardKind::Html, 30);
        let port = FakeDashboardsPort {
            list: vec![sum.clone()],
            selected: "web".into(),
            active: Some(DashboardDetail {
                summary: sum.clone(),
                html: Some("<html><body><h1>Hello</h1></body></html>".into()),
                ..DashboardDetail::default()
            }),
            error: String::new(),
            toast: String::new(),
        };
        let vm = project_surface(&port, false);
        assert!(vm.html_has_content);
        assert!(vm.html_preview.contains("Hello"));
        assert!(vm.html_length_label.ends_with("KB"));

        let empty_port = FakeDashboardsPort {
            list: vec![sum],
            selected: "web".into(),
            active: None,
            error: String::new(),
            toast: String::new(),
        };
        let fb = project_surface(&empty_port, false);
        assert_eq!(fb.active_title, "Title web");
        assert_eq!(fb.active_kind, "html");
        assert_eq!(fb.auto_refresh_sec, 0);
    }

    #[test]
    fn loopback_host_validation_and_bridge_injection_work() {
        assert!(!is_allowed_loopback_host(None, 8123), "missing Host must be rejected");
        assert!(is_allowed_loopback_host(Some("127.0.0.1:8123"), 8123));
        assert!(!is_allowed_loopback_host(Some("127.0.0.1:9999"), 8123));
        assert!(!is_allowed_loopback_host(Some("localhost:8123"), 8123));
        assert!(!is_allowed_loopback_host(Some("evil.example:8123"), 8123));

        assert!(!is_allowed_loopback_origin(None, 8123));
        assert!(is_allowed_loopback_origin(Some("http://127.0.0.1:8123"), 8123));
        assert!(!is_allowed_loopback_origin(Some("http://127.0.0.1:9999"), 8123));
        assert!(!is_allowed_loopback_origin(Some("https://evil.example"), 8123));

        assert!(is_json_content_type(Some("application/json")));
        assert!(is_json_content_type(Some("application/json; charset=utf-8")));
        assert!(!is_json_content_type(Some("text/plain")));
        assert!(!is_json_content_type(None));

        assert!(is_valid_bridge_token(Some("tok1"), "tok1"));
        assert!(!is_valid_bridge_token(Some("tok2"), "tok1"));
        assert!(!is_valid_bridge_token(None, "tok1"));
        assert!(!is_valid_bridge_token(Some(""), ""));

        assert!(DASHBOARD_CSP.contains("default-src 'none'"));
        assert!(DASHBOARD_CSP.contains("frame-src 'none'"));
        assert!(DASHBOARD_CSP.contains("object-src 'none'"));
        assert!(DASHBOARD_CSP.contains("base-uri 'none'"));
        assert!(DASHBOARD_CSP.contains("form-action 'none'"));

        let injected = inject_bridge_script("<html><HEAD><title>T</title></HEAD></html>", "tok1");
        assert!(injected.contains("/dashboard/tok1"));
        assert!(injected.contains("X-Pod-Dashboard-Token"));
        assert!(injected.find("<script>").unwrap() > injected.find("<HEAD>").unwrap());
    }

    #[test]
    fn rail_icon_key_maps_sf_symbols_with_dashboard_fallback() {
        assert_eq!(rail_icon_key("mine", "waveform.path.ecg"), "pulse");
        assert_eq!(rail_icon_key("mine", "  Waveform.Path.ECG  "), "pulse");
        assert_eq!(rail_icon_key("mine", "bolt.fill"), "summon");
        assert_eq!(rail_icon_key("mine", "terminal"), "terminal");
        assert_eq!(rail_icon_key("mine", "doc.text"), "document");
        assert_eq!(rail_icon_key("mine", "rectangle.grid.2x2"), "dashboards");
        assert_eq!(rail_icon_key("mine", ""), "dashboards");
        assert_eq!(rail_icon_key("mine", "unknown.symbol"), "dashboards");
        for (symbol, key) in [
            ("square.and.pencil", "new"),
            ("flask", "flask"),
            ("puzzlepiece.extension", "skills"),
            ("cpu", "model"),
            ("waveform", "oracle"),
            ("list.bullet.rectangle", "list"),
            ("sparkles", "dashboards"),
            ("wand.and.stars", "dashboards"),
        ] {
            assert_eq!(rail_icon_key("mine", symbol), key, "{symbol}");
        }
        assert_eq!(rail_icon_key("fantasy-pulse", "wand.and.stars"), "flask");
        assert_eq!(rail_icon_key("pulse-briefing", "waveform.path.ecg"), "flask");
    }
}
