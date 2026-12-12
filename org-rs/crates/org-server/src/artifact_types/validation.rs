//! Validate the unbound, declarative wire format. Only the Host binds data.
//! Keep structural discriminators literal so a template cannot select a renderer.
use org_core::ApiError;
use serde_json::Value;
use std::collections::HashSet;

type Check = Result<(), ApiError>;

fn invalid(reason: &'static str) -> ApiError {
    ApiError::bad_request("invalid_artifact_type", reason)
}

pub(super) fn check_id(id: &str) -> Check {
    if !(2..=64).contains(&id.len())
        || !id.starts_with(|c: char| c.is_ascii_lowercase())
        || id.ends_with(['-', '_'])
        || !id
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'_' | b'-'))
        || matches!(
            id,
            "native_ui"
                | "decision"
                | "question"
                | "html_form"
                | "render_spec"
                | "plan"
                | "document"
                | "research"
                | "data"
                | "code_change"
                | "release"
                | "directory"
                | "workflow_run"
                | "file"
                | "report"
                | "image"
                | "image_gallery"
                | "live_task"
                | "event"
                | "countdown"
                | "story"
                | "audio"
                | "video"
        )
    {
        return Err(invalid("invalid type_id"));
    }
    Ok(())
}

fn text(value: &Value) -> Result<&str, ApiError> {
    value
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| invalid("expected a nonempty string"))
}

fn scalar(value: &Value) -> bool {
    value.is_string() || value.is_number() || value.is_boolean()
}

// Unknown fields are rejected, including nested manifest and execution hooks.
// A scalar field cannot smuggle an object that a different client interprets.
fn fields(value: &Value, simple: &[&str], structured: &[&str]) -> Check {
    let object = value
        .as_object()
        .ok_or_else(|| invalid("expected an object"))?;
    for (key, v) in object {
        if !structured.contains(&key.as_str()) && !(simple.contains(&key.as_str()) && scalar(v)) {
            return Err(invalid("unsupported field or value in native definition"));
        }
    }
    Ok(())
}

fn binding(value: &Value) -> bool {
    value
        .as_str()
        .and_then(|s| s.strip_prefix("{{")?.strip_suffix("}}"))
        .is_some_and(|s| !s.trim().is_empty() && !s.contains(['{', '}']))
}

fn array(value: &Value) -> Result<&[Value], ApiError> {
    value
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| invalid("expected an array"))
}

fn free_key(key: &str) -> bool {
    !key.trim().is_empty()
        && !key.contains(['{', '}'])
        && !matches!(
            key.to_ascii_lowercase().as_str(),
            "command"
                | "action_command"
                | "actioncommand"
                | "action-command"
                | "html"
                | "html_file"
                | "script"
                | "javascript"
        )
}

pub(super) fn definition(id: &str, v: &Value) -> Check {
    check_id(id)?;
    fields(
        v,
        &[
            "schema",
            "type_id",
            "name",
            "desktop_only",
            "refresh_interval_sec",
        ],
        &["parameters", "spec", "desktop_layout"],
    )?;
    if v["schema"] != "pod_ui_v1" || v["type_id"] != id {
        return Err(invalid("expected pod_ui_v1 and matching type_id"));
    }
    if text(&v["name"])?.chars().count() > 120 {
        return Err(invalid("type name is too long"));
    }
    if v.get("desktop_only").is_some_and(|x| !x.is_boolean())
        || v.get("refresh_interval_sec")
            .is_some_and(|x| !matches!(x.as_u64(), Some(0 | 5..=4_294_967_295)))
    {
        return Err(invalid("invalid desktop_only or refresh_interval_sec"));
    }
    if let Some(params) = v.get("parameters") {
        let params = params
            .as_object()
            .ok_or_else(|| invalid("expected a parameter map"))?;
        for (key, kind) in params {
            if !free_key(key)
                || key.len() > 64
                || key.ends_with('_')
                || !key.starts_with(|c: char| c.is_ascii_lowercase())
                || !key
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
                || !matches!(
                    kind.as_str(),
                    Some("string" | "number" | "boolean" | "array" | "object")
                )
            {
                return Err(invalid("invalid parameter name or type"));
            }
        }
    }
    layout(&v["spec"])?;
    if let Some(desktop) = v.get("desktop_layout") {
        layout(desktop)?;
    }
    Ok(())
}

fn layout(v: &Value) -> Check {
    fields(v, &[], &["header", "blocks", "sections"])?;
    if v.get("header").is_none() && v.get("blocks").is_none() && v.get("sections").is_none() {
        return Err(invalid("missing native layout"));
    }
    if let Some(header) = v.get("header") {
        fields(header, &["title", "subtitle", "badge", "badge_tone"], &[])?;
    }
    let mut ids = HashSet::new();
    if let Some(top) = v.get("blocks") {
        blocks(top, &mut ids, 0)?;
    }
    if let Some(sections) = v.get("sections") {
        for section in array(sections)? {
            fields(section, &["id", "title", "subtitle"], &["blocks"])?;
            blocks(&section["blocks"], &mut ids, 0)?;
        }
    }
    Ok(())
}

fn blocks<'a>(list: &'a Value, ids: &mut HashSet<&'a str>, depth: usize) -> Check {
    if depth > 12 {
        return Err(invalid("native UI nested too deeply"));
    }
    for block in array(list)? {
        if let Some(id) = block.get("id") {
            if text(id)?.contains("{{") || !ids.insert(text(id)?) {
                return Err(invalid("duplicate block id"));
            }
        }
        let kind = block.get("type").map(text).transpose()?.unwrap_or("card");
        let nested: &[&str] = match kind {
            "tabs" | "split" | "columns" | "metrics" | "kpi" | "stats" | "progress" | "gauges"
            | "chart" | "bars" | "sparkline" | "list" | "rows" | "kv" | "key_value"
            | "timeline" | "pills" | "tags" | "status" | "actions" | "buttons" => &["items"],
            "collapsible" => &["blocks"],
            "table" => &["headers", "rows"],
            "card" | "divider" | "header" | "filter_bar" | "code" | "diff" | "markdown" => &[],
            _ => return Err(invalid("unknown native block type")),
        };
        fields(
            block,
            &[
                "type",
                "id",
                "title",
                "subtitle",
                "badge",
                "badge_tone",
                "icon",
                "tone",
                "body",
                "text",
                "language",
                "columns",
                "style",
                "expanded",
                "placeholder",
                "dense",
                "sortable",
                "filterable",
            ],
            nested,
        )?;
        if let Some(style) = block.get("style") {
            if kind == "chart"
                && !binding(style)
                && !matches!(style.as_str(), Some("line" | "sparkline" | "bar" | "bars"))
            {
                return Err(invalid("invalid chart style"));
            }
        }
        for flag in ["expanded", "dense", "sortable", "filterable"] {
            if block
                .get(flag)
                .is_some_and(|x| !x.is_boolean() && !binding(x))
            {
                return Err(invalid("invalid block flag"));
            }
        }
        match kind {
            "collapsible" => blocks(&block["blocks"], ids, depth + 1)?,
            "tabs" | "split" | "columns" => {
                if array(&block["items"])?.is_empty() {
                    return Err(invalid("missing panes"));
                }
                let mut tabs = HashSet::new();
                for pane in array(&block["items"])? {
                    fields(pane, &["id", "title"], &["blocks"])?;
                    if kind == "tabs" {
                        text(&pane["title"])?;
                        if text(&pane["id"])?.contains("{{") || !tabs.insert(text(&pane["id"])?) {
                            return Err(invalid("duplicate tab id"));
                        }
                    }
                    blocks(&pane["blocks"], ids, depth + 1)?;
                }
            }
            "table" => {
                let headers = &block["headers"];
                if !binding(headers)
                    && (array(headers)?.is_empty() || !array(headers)?.iter().all(Value::is_string))
                {
                    return Err(invalid("expected text table headers"));
                }
                if !binding(&block["rows"]) {
                    for row in array(&block["rows"])? {
                        cells(row)?;
                        if row
                            .as_array()
                            .zip(headers.as_array())
                            .is_some_and(|(r, h)| r.len() != h.len())
                        {
                            return Err(invalid("table row width differs from headers"));
                        }
                    }
                }
            }
            "code" | "diff" | "markdown" if !block["body"].is_string() => {
                return Err(invalid("missing text body"))
            }
            _ if nested.contains(&"items") => items(kind, &block["items"])?,
            _ => {}
        }
    }
    Ok(())
}

fn cells(v: &Value) -> Check {
    if !binding(v) && !array(v)?.iter().all(scalar) {
        return Err(invalid("expected scalar table cells"));
    }
    Ok(())
}

fn items(kind: &str, v: &Value) -> Check {
    if binding(v) {
        return Ok(());
    }
    for item in array(v)? {
        fields(
            item,
            &[
                "id", "label", "title", "subtitle", "value", "max", "detail", "delta", "tone",
                "icon", "badge", "style",
            ],
            &["action"],
        )?;
        match kind {
            "list" | "rows" | "timeline" => {
                text(&item["title"])?;
            }
            "kv" | "key_value" if item.get("title").is_some() => {
                text(&item["title"])?;
            }
            _ => {
                text(&item["label"])?;
            }
        }
        if matches!(kind, "metrics" | "kpi" | "stats" | "kv" | "key_value")
            && !scalar(&item["value"])
        {
            return Err(invalid("expected metric value"));
        }
        if matches!(kind, "progress" | "gauges" | "chart" | "bars" | "sparkline")
            && !item["value"].is_number()
            && !binding(&item["value"])
        {
            return Err(invalid("expected chart or progress number"));
        }
        if let Some(action) = item.get("action") {
            check_action(action)?;
        } else if matches!(kind, "actions" | "buttons") {
            return Err(invalid("missing button action"));
        }
    }
    Ok(())
}

fn check_action(v: &Value) -> Check {
    fields(v, &["type", "id", "session", "text", "url"], &["payload"])?;
    let kind = match v.get("type") {
        Some(t) => text(t)?,
        None => {
            text(&v["id"])?;
            "action"
        }
    };
    if kind != "open_url" && v.get("url").is_some() {
        return Err(invalid("only open_url takes a URL"));
    }
    match kind {
        "refresh" => {}
        "action" => {
            text(&v["id"])?;
        }
        "send_agent" | "open_chat" => {
            text(&v["session"])?;
            if kind == "send_agent" {
                text(&v["text"])?;
            }
        }
        "open_url" => {
            let raw = text(&v["url"])?;
            if !binding(&v["url"])
                && !reqwest::Url::parse(raw)
                    .is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.has_host())
            {
                return Err(invalid("expected a web URL"));
            }
        }
        _ => return Err(invalid("unknown native action")),
    }
    if let Some(payload) = v.get("payload") {
        if !binding(payload)
            && !payload
                .as_object()
                .is_some_and(|obj| obj.iter().all(|(k, val)| free_key(k) && scalar(val)))
        {
            return Err(invalid("expected a flat action payload"));
        }
    }
    Ok(())
}
