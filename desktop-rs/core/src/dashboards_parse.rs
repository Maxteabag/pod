//! Lenient JSON parsing for `pod_ui_v1` and `pod_ui_v2` native dashboard/artifact specs.

use serde_json::{Map, Value};

use crate::json::{self, Object};

use super::{
    DashboardTone, NativeActionItem, NativeArtifact, NativeChartPoint, NativeDashboardAction,
    NativeDashboardBlock, NativeDashboardHeader, NativeDashboardSection, NativeDashboardSpec,
    NativeGroup, NativeListItem, NativeMetric, NativePill, NativeProgress, media, opt_string,
    parse_badge_count, scalar_string,
};

fn parse_action(value: &Value) -> Option<NativeDashboardAction> {
    let obj = value.as_object()?;
    let kind = json::string(obj, "type");
    let id = {
        let aid = json::string(obj, "action_id");
        if aid.is_empty() {
            json::string(obj, "id")
        } else {
            aid
        }
    };
    if kind.is_empty() && id.is_empty() {
        return None;
    }
    let payload = obj
        .get("payload")
        .cloned()
        .unwrap_or_else(|| Value::Object(Map::new()));
    let kind_norm = if kind.is_empty() {
        "action".to_owned()
    } else {
        kind.to_ascii_lowercase()
    };
    let spec = if kind_norm == "drill_down" {
        obj.get("spec").and_then(parse_native_spec).map(Box::new)
    } else {
        None
    };
    Some(NativeDashboardAction {
        kind: kind_norm,
        id,
        title: json::string(obj, "title"),
        payload,
        session: json::string(obj, "session"),
        text: json::string(obj, "text"),
        url: json::string(obj, "url"),
        spec,
    })
}

fn action_item(obj: &Object) -> Option<NativeActionItem> {
    let action = obj.get("action").and_then(parse_action)?;
    let label = json::string(obj, "label");
    if label.is_empty() {
        return None;
    }
    let style = json::string(obj, "style").to_ascii_lowercase();
    Some(NativeActionItem {
        label,
        icon: json::string(obj, "icon"),
        style: if style.is_empty() {
            "secondary".to_owned()
        } else {
            style
        },
        action,
    })
}

/// A spec's own page-menu entries: `menu`, or its alias `menu_actions`. An
/// entry without a name, or whose action would do nothing, is left out.
pub(super) fn menu(spec: &Object) -> Vec<NativeActionItem> {
    let Some(entries) = ["menu", "menu_actions"]
        .iter()
        .find_map(|key| spec.get(*key).and_then(Value::as_array))
    else {
        return Vec::new();
    };
    entries
        .iter()
        .filter_map(Value::as_object)
        .filter_map(action_item)
        .filter(|item| !item.label.trim().is_empty() && item.action.is_complete())
        .collect()
}

fn parse_hero_action(value: &Value, default_style: &str) -> Option<NativeActionItem> {
    let obj = value.as_object()?;
    let (action, label_src) = if let Some(inner) = obj.get("action") {
        (parse_action(inner)?, obj)
    } else {
        (parse_action(value)?, obj)
    };
    let label = {
        let l = json::string(label_src, "label");
        if !l.is_empty() {
            l
        } else if !action.id.is_empty() {
            action.id.clone()
        } else {
            match action.kind.as_str() {
                // i18n: Dashboards, a button that gets the newest numbers, when the dashboard gave it no text
                "refresh" => crate::tr!("Refresh"),
                // i18n: Dashboards, a button that opens an agent's chat, when the dashboard gave it no text
                "open_chat" => crate::tr!("Open chat"),
                // i18n: Dashboards, a button that sends a message, when the dashboard gave it no text
                "send_agent" => crate::tr!("Send"),
                // i18n: Dashboards, a button that opens a web page, when the dashboard gave it no text
                "open_url" => crate::tr!("Open link"),
                other => other.to_owned(),
            }
        }
    };
    let style = json::string(label_src, "style").to_ascii_lowercase();
    Some(NativeActionItem {
        label,
        icon: json::string(label_src, "icon"),
        style: if style.is_empty() {
            default_style.to_owned()
        } else {
            style
        },
        action,
    })
}

fn header(obj: &Object) -> NativeDashboardHeader {
    NativeDashboardHeader {
        title: json::string(obj, "title"),
        subtitle: json::string(obj, "subtitle"),
        badge: json::string(obj, "badge"),
        badge_tone: DashboardTone::parse(&json::string(obj, "badge_tone")),
        badge_count: parse_badge_count(obj),
    }
}

fn parse_group(obj: &Object) -> NativeGroup {
    let title = {
        let l = json::string(obj, "label");
        if l.is_empty() {
            json::string(obj, "title")
        } else {
            l
        }
    };
    NativeGroup {
        id: json::string(obj, "id"),
        title,
        subtitle: json::string(obj, "subtitle"),
        badge: json::string(obj, "badge"),
        tone: DashboardTone::parse(&json::string(obj, "tone")),
        blocks: obj
            .get("blocks")
            .and_then(Value::as_array)
            .map(|blocks| blocks.iter().filter_map(parse_block).collect())
            .unwrap_or_default(),
    }
}

// Keep legacy leaves intact and use a heading group for optional block titles.
fn parse_block(value: &Value) -> Option<NativeDashboardBlock> {
    let block = parse_content(value)?;
    let title = value
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if title.is_empty()
        || matches!(
            block,
            NativeDashboardBlock::Group { .. }
                | NativeDashboardBlock::Header(_)
                | NativeDashboardBlock::Hero { .. }
                | NativeDashboardBlock::Grid { .. }
                | NativeDashboardBlock::Disclosure { .. }
                | NativeDashboardBlock::Code { .. }
                | NativeDashboardBlock::Kv { .. }
                | NativeDashboardBlock::Input { .. }
                | NativeDashboardBlock::Card { .. }
                | NativeDashboardBlock::Chart { .. }
                | NativeDashboardBlock::Image { .. }
                | NativeDashboardBlock::Audio { .. }
                | NativeDashboardBlock::Video { .. }
        )
    {
        return Some(block);
    }
    Some(NativeDashboardBlock::Group {
        kind: "heading".into(),
        group: NativeGroup {
            id: String::new(),
            title: title.to_owned(),
            subtitle: String::new(),
            badge: String::new(),
            tone: DashboardTone::Muted,
            blocks: vec![block],
        },
        expanded: true,
        selected: String::new(),
        items: vec![],
    })
}

fn parse_content(value: &Value) -> Option<NativeDashboardBlock> {
    let obj = value.as_object()?;
    let raw_type = json::string(obj, "type").to_ascii_lowercase();
    let kind = if raw_type.is_empty() {
        "card"
    } else {
        raw_type.as_str()
    };

    match kind {
        "header" => Some(NativeDashboardBlock::Header(header(obj))),
        "hero" => {
            let title = json::string(obj, "title");
            if title.is_empty() {
                return None;
            }
            Some(NativeDashboardBlock::Hero {
                eyebrow: json::string(obj, "eyebrow"),
                title,
                subtitle: json::string(obj, "subtitle"),
                badge: json::string(obj, "badge"),
                tone: DashboardTone::parse(&json::string(obj, "tone")),
                icon: json::string(obj, "icon"),
                primary_action: obj
                    .get("primary_action")
                    .and_then(|v| parse_hero_action(v, "primary")),
                secondary_action: obj
                    .get("secondary_action")
                    .and_then(|v| parse_hero_action(v, "secondary")),
            })
        }
        "grid" => {
            let columns = obj
                .get("columns")
                .and_then(Value::as_u64)
                .map(|c| c.clamp(2, 3) as u8)
                .unwrap_or(2);
            let mut blocks: Vec<NativeDashboardBlock> = Vec::new();
            if let Some(arr) = obj.get("blocks").and_then(Value::as_array) {
                blocks.extend(arr.iter().filter_map(parse_block));
            } else if let Some(arr) = obj.get("items").and_then(Value::as_array) {
                for entry in arr {
                    if let Some(inner) = entry.get("blocks").and_then(Value::as_array) {
                        blocks.extend(inner.iter().filter_map(parse_block));
                    } else if let Some(b) = parse_block(entry) {
                        blocks.push(b);
                    }
                }
            }
            (!blocks.is_empty()).then_some(NativeDashboardBlock::Grid { columns, blocks })
        }
        "disclosure" => {
            let title = json::string(obj, "title");
            let blocks: Vec<NativeDashboardBlock> = obj
                .get("blocks")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(parse_block).collect())
                .unwrap_or_default();
            Some(NativeDashboardBlock::Disclosure {
                id: json::string(obj, "id"),
                title,
                subtitle: json::string(obj, "subtitle"),
                badge: json::string(obj, "badge"),
                tone: DashboardTone::parse(&json::string(obj, "tone")),
                expanded: obj
                    .get("expanded")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                blocks,
            })
        }
        "tabs" => {
            let panes = obj.get("tabs").or_else(|| obj.get("items"));
            Some(NativeDashboardBlock::Group {
                kind: "tabs".to_owned(),
                group: parse_group(obj),
                expanded: false,
                selected: json::string(obj, "selected"),
                items: panes
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_object)
                            .map(parse_group)
                            .collect()
                    })
                    .unwrap_or_default(),
            })
        }
        "collapsible" | "split" | "columns" => Some(NativeDashboardBlock::Group {
            kind: kind.to_owned(),
            group: parse_group(obj),
            expanded: obj
                .get("expanded")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            selected: String::new(),
            items: obj
                .get("items")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_object)
                        .map(parse_group)
                        .collect()
                })
                .unwrap_or_default(),
        }),
        "filter_bar" => Some(NativeDashboardBlock::Filter {
            id: json::string(obj, "id"),
            placeholder: json::string(obj, "placeholder"),
        }),
        "code" => {
            let code = obj
                .get("code")
                .or_else(|| obj.get("body"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let max_lines = obj
                .get("max_lines")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .filter(|&n| n > 0);
            Some(NativeDashboardBlock::Code {
                title: json::string(obj, "title"),
                language: json::string(obj, "language"),
                code,
                max_lines,
                copyable: obj
                    .get("copyable")
                    .and_then(Value::as_bool)
                    .unwrap_or(true),
            })
        }
        "diff" | "markdown" => Some(NativeDashboardBlock::Text {
            kind: kind.to_owned(),
            body: obj
                .get("body")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        }),
        "input" => {
            let action_id = json::string(obj, "action_id");
            if action_id.is_empty() {
                return None;
            }
            let button_label = {
                let b = json::string(obj, "button_label");
                if !b.is_empty() {
                    b
                } else {
                    let s = json::string(obj, "submit_label");
                    if !s.is_empty() { s } else { "Send".to_owned() }
                }
            };
            let payload_key = {
                let k = json::string(obj, "payload_key");
                if k.is_empty() { "text".to_owned() } else { k }
            };
            Some(NativeDashboardBlock::Input {
                id: json::string(obj, "id"),
                label: json::string(obj, "label"),
                placeholder: json::string(obj, "placeholder"),
                button_label,
                action_id,
                payload_key,
            })
        }
        "metrics" | "kpi" | "stats" => {
            let items: Vec<NativeMetric> = obj
                .get("items")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_object)
                        .map(|m| NativeMetric {
                            label: json::string(m, "label"),
                            value: scalar_string(m.get("value")),
                            delta: json::string(m, "delta"),
                            tone: DashboardTone::parse(&json::string(m, "tone")),
                            icon: json::string(m, "icon"),
                        })
                        .filter(|m| !m.label.is_empty() || !m.value.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            if items.is_empty() {
                return None;
            }
            let default_cols = if items.len() == 4 {
                4
            } else if items.len() == 3 {
                3
            } else {
                2
            };
            let columns = obj
                .get("columns")
                .and_then(Value::as_u64)
                .map(|c| c.clamp(1, 4) as u8)
                .unwrap_or(default_cols);
            Some(NativeDashboardBlock::Metrics { columns, items })
        }
        "progress" | "gauges" => {
            let items: Vec<NativeProgress> = obj
                .get("items")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_object)
                        .map(|p| NativeProgress {
                            label: json::string(p, "label"),
                            value: p.get("value").and_then(Value::as_f64).unwrap_or(0.0),
                            max: p.get("max").and_then(Value::as_f64).unwrap_or(100.0),
                            detail: json::string(p, "detail"),
                            tone: DashboardTone::parse(&json::string(p, "tone")),
                        })
                        .collect()
                })
                .unwrap_or_default();
            (!items.is_empty()).then_some(NativeDashboardBlock::Progress { items })
        }
        "chart" | "bars" | "sparkline" => {
            let items: Vec<NativeChartPoint> = obj
                .get("items")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_object)
                        .map(|c| NativeChartPoint {
                            label: json::string(c, "label"),
                            value: c.get("value").and_then(Value::as_f64).unwrap_or(0.0),
                            tone: DashboardTone::parse(&json::string(c, "tone")),
                        })
                        .collect()
                })
                .unwrap_or_default();
            (!items.is_empty()).then_some(NativeDashboardBlock::Chart {
                title: json::string(obj, "title"),
                subtitle: json::string(obj, "subtitle"),
                unit: json::string(obj, "unit"),
                style: opt_string(obj, "style").unwrap_or_else(|| kind.to_owned()),
                items,
            })
        }
        "kv" | "key_value" => {
            let items: Vec<NativeListItem> = obj
                .get("items")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_object)
                        .map(|row| {
                            let key = {
                                let k = json::string(row, "key");
                                if !k.is_empty() {
                                    k
                                } else {
                                    let l = json::string(row, "label");
                                    if !l.is_empty() {
                                        l
                                    } else {
                                        json::string(row, "title")
                                    }
                                }
                            };
                            NativeListItem {
                                title: key,
                                subtitle: String::new(),
                                time: String::new(),
                                value: scalar_string(row.get("value")),
                                badge: String::new(),
                                tone: DashboardTone::parse(&json::string(row, "tone")),
                                icon: json::string(row, "icon"),
                                copyable: json::truthy(row.get("copyable")),
                                action: None,
                            }
                        })
                        .filter(|r| !r.title.is_empty() || !r.value.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            (!items.is_empty()).then_some(NativeDashboardBlock::Kv {
                title: json::string(obj, "title"),
                items,
            })
        }
        "list" | "rows" | "timeline" => {
            let raw_items = obj.get("items").or_else(|| obj.get("rows"));
            let items: Vec<NativeListItem> = raw_items
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_object)
                        .map(|row| {
                            let title = {
                                let t = json::string(row, "title");
                                if t.is_empty() {
                                    json::string(row, "label")
                                } else {
                                    t
                                }
                            };
                            let subtitle = {
                                let d = json::string(row, "detail");
                                if d.is_empty() {
                                    json::string(row, "subtitle")
                                } else {
                                    d
                                }
                            };
                            NativeListItem {
                                title,
                                subtitle,
                                time: json::string(row, "time"),
                                value: scalar_string(row.get("value")),
                                badge: json::string(row, "badge"),
                                tone: DashboardTone::parse(&json::string(row, "tone")),
                                icon: json::string(row, "icon"),
                                copyable: false,
                                action: row.get("action").and_then(parse_action),
                            }
                        })
                        .filter(|r| !r.title.is_empty() || !r.value.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            (!items.is_empty()).then_some(if kind == "timeline" {
                NativeDashboardBlock::Timeline { items }
            } else {
                NativeDashboardBlock::List { items }
            })
        }
        "pills" | "tags" | "status" => {
            let items: Vec<NativePill> = obj
                .get("items")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_object)
                        .map(|p| NativePill {
                            label: json::string(p, "label"),
                            icon: json::string(p, "icon"),
                            tone: DashboardTone::parse(&json::string(p, "tone")),
                        })
                        .filter(|p| !p.label.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            (!items.is_empty()).then_some(NativeDashboardBlock::Pills { items })
        }
        "actions" | "buttons" => {
            let items: Vec<NativeActionItem> = obj
                .get("items")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_object)
                        .filter_map(action_item)
                        .collect()
                })
                .unwrap_or_default();
            (!items.is_empty()).then_some(NativeDashboardBlock::Actions { items })
        }
        "table" => {
            let headers: Vec<String> = obj
                .get("headers")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().map(|v| scalar_string(Some(v))).collect())
                .unwrap_or_default();
            let raw_rows = obj.get("rows").or_else(|| obj.get("items"));
            let rows: Vec<Vec<String>> = raw_rows
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_array)
                        .map(|r| r.iter().map(|v| scalar_string(Some(v))).collect())
                        .collect()
                })
                .unwrap_or_default();
            if headers.is_empty() && rows.is_empty() {
                None
            } else {
                Some(NativeDashboardBlock::Table {
                    id: json::string(obj, "id"),
                    dense: json::truthy(obj.get("dense")),
                    sortable: obj.get("sortable").and_then(Value::as_bool).unwrap_or(true),
                    filterable: obj
                        .get("filterable")
                        .and_then(Value::as_bool)
                        .unwrap_or(true),
                    headers,
                    rows,
                })
            }
        }
        "image" => media::parse_image(obj, obj.get("action").and_then(parse_action)),
        "audio" => media::parse_audio(obj),
        "video" => media::parse_video(obj),
        "divider" => Some(NativeDashboardBlock::Divider),
        _ => {
            let title = json::string(obj, "title");
            let body = {
                let b = json::string(obj, "body");
                if b.is_empty() {
                    json::string(obj, "text")
                } else {
                    b
                }
            };
            if title.is_empty() && body.is_empty() {
                None
            } else {
                Some(NativeDashboardBlock::Card {
                    title,
                    body,
                    icon: json::string(obj, "icon"),
                    tone: DashboardTone::parse(&json::string(obj, "tone")),
                })
            }
        }
    }
}

/// Parses a `NativeDashboardSpec` JSON value (also accepting shorthand top-level `blocks`/`sections`).
pub fn parse_native_spec(value: &Value) -> Option<NativeDashboardSpec> {
    let obj = value.as_object()?;
    let header = obj.get("header").and_then(Value::as_object).map(header);

    let mut sections: Vec<NativeDashboardSection> = Vec::new();
    if let Some(top_blocks) = obj.get("blocks").and_then(Value::as_array) {
        let parsed: Vec<NativeDashboardBlock> = top_blocks.iter().filter_map(parse_block).collect();
        if !parsed.is_empty() {
            sections.push(NativeDashboardSection {
                title: String::new(),
                subtitle: String::new(),
                blocks: parsed,
            });
        }
    }
    if let Some(raw_sections) = obj.get("sections").and_then(Value::as_array) {
        for sec in raw_sections.iter().filter_map(Value::as_object) {
            let blocks: Vec<NativeDashboardBlock> = sec
                .get("blocks")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(parse_block).collect())
                .unwrap_or_default();
            let title = json::string(sec, "title");
            let subtitle = json::string(sec, "subtitle");
            if !title.is_empty() || !blocks.is_empty() {
                sections.push(NativeDashboardSection {
                    title,
                    subtitle,
                    blocks,
                });
            }
        }
    }

    let spec = NativeDashboardSpec { header, sections, menu: menu(obj) };
    (!spec.is_empty()).then_some(spec)
}

pub(super) fn parse_desktop_spec(value: &Value) -> Option<NativeDashboardSpec> {
    value
        .get("desktop_layout")
        .and_then(parse_native_spec)
        .or_else(|| parse_native_spec(value))
}

pub fn native_payload(row: &Value) -> Option<&Value> {
    if row.get("type")?.as_str()? != "native_ui" {
        return None;
    }
    let payload = row.get("payload").filter(|v| v.is_object()).unwrap_or(row);
    matches!(payload.get("schema")?.as_str()?, "pod_ui_v1" | "pod_ui_v2").then_some(payload)
}

pub fn native_artifact(row: &Value) -> Option<NativeArtifact> {
    let payload = native_payload(row)?.as_object()?;
    let layout = payload
        .get("desktop_layout")
        .or_else(|| payload.get("spec"))?;
    let spec = parse_native_spec(layout).or_else(|| {
        (layout["blocks"].is_array() || layout["sections"].is_array())
            .then(NativeDashboardSpec::default)
    })?;
    Some(NativeArtifact {
        id: opt_string(row.as_object()?, "artifact_id")?,
        title: json::string(row.as_object()?, "title"),
        revision: payload.get("revision")?.as_u64()?,
        spec,
        type_id: json::string(payload, "type_id"),
        portable_digest: if payload.get("source").and_then(Value::as_str) == Some("local") {
            json::string(payload, "portable_digest")
        } else {
            String::new()
        },
        has_action_command: json::truthy(payload.get("has_action_command")),
        has_command: json::truthy(payload.get("has_command")),
        refresh_interval_sec: payload
            .get("refresh_interval_sec")
            .and_then(Value::as_u64)
            .unwrap_or(0),
    })
}
