//! Check the dashboard-compatible tree before storage and after binding.
//! Unknown code paths never become button targets.
use super::bind;
use serde_json::Value;
use std::collections::HashSet;

type Check = Result<(), String>;

fn placeholder(v: &Value, template: bool) -> bool {
    template && v.as_str().and_then(bind::exact).is_some()
}

fn array(v: &Value) -> Result<&[Value], String> {
    v.as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| "expected a native UI array".to_owned())
}

fn text(v: &Value) -> Result<&str, String> {
    v.as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| "expected nonempty native UI text".to_owned())
}

fn text_fields(row: &Value, names: &[&str]) -> Check {
    for &key in names {
        if row.get(key).is_some_and(|v| !v.is_null() && !v.is_string()) {
            return Err(format!("native UI {key} must be text"));
        }
    }
    Ok(())
}

/// Normalize only known containers. Never reinterpret payload data,
/// sample text or action arguments as additional children.
pub(super) fn normalize(spec: &mut Value) -> Check {
    fn children(nodes: &mut Value, depth: usize) -> Check {
        if depth > 12 {
            return Err("native UI layout is nested too deeply".into());
        }
        for block in nodes.as_array_mut().ok_or("expected blocks")? {
            let obj = block.as_object_mut().ok_or("expected block")?;
            let alias = match obj.get("type").and_then(Value::as_str) {
                Some("kv" | "key_value") => {
                    obj.insert("type".into(), Value::String("kv".into()));
                    if let Some(items) = obj.get_mut("items").and_then(Value::as_array_mut) {
                        for item in items {
                            let row = item.as_object_mut().ok_or("expected key/value item")?;
                            if let Some(title) = row.remove("title") {
                                row.entry("label").or_insert(title);
                            }
                        }
                    }
                    None
                }
                Some("table") => {
                    // Both viewers get the same defaults even if their
                    // older dashboard-only implementations differ.
                    for flag in ["sortable", "filterable"] {
                        obj.entry(flag).or_insert(Value::Bool(true));
                    }
                    Some(("items", "rows"))
                }
                Some("list" | "rows" | "timeline") => Some(("rows", "items")),
                Some("tabs" | "split" | "columns") => {
                    if let Some(items) = obj.get_mut("items").and_then(Value::as_array_mut) {
                        for item in items {
                            if let Some(inner) = item.get_mut("blocks") {
                                children(inner, depth + 1)?;
                            }
                        }
                    }
                    None
                }
                Some("collapsible") => {
                    if let Some(inner) = obj.get_mut("blocks") {
                        children(inner, depth + 1)?;
                    }
                    None
                }
                _ => None,
            };
            if let Some((other, canonical)) = alias
                && let Some(value) = obj.remove(other)
                && obj.insert(canonical.into(), value).is_some()
            {
                return Err("supply either items or rows".into());
            }
            if matches!(
                obj.get("type").and_then(Value::as_str),
                Some("list" | "rows" | "timeline" | "actions" | "buttons")
            ) && let Some(items) = obj.get_mut("items").and_then(Value::as_array_mut)
            {
                for item in items {
                    if let Some(action) = item.get_mut("action").and_then(Value::as_object_mut)
                        && !action.contains_key("type")
                        && action.contains_key("id")
                    {
                        action.insert("type".into(), Value::String("action".into()));
                    }
                }
            }
        }
        Ok(())
    }
    if let Some(nodes) = spec.get_mut("blocks") {
        children(nodes, 0)?;
    }
    if let Some(sections) = spec.get_mut("sections").and_then(Value::as_array_mut) {
        for section in sections {
            if let Some(nodes) = section.get_mut("blocks") {
                children(nodes, 0)?;
            }
        }
    }
    Ok(())
}

pub(super) fn validate(spec: &Value, template: bool) -> Check {
    if !spec.is_object()
        || !["header", "blocks", "sections"]
            .iter()
            .any(|k| spec.get(*k).is_some())
    {
        return Err("expected dashboard header, blocks or sections".into());
    }
    if spec
        .get("header")
        .is_some_and(|h| !h.is_object() && !placeholder(h, template))
    {
        return Err("expected header object".into());
    }
    text_fields(
        &spec["header"],
        &["title", "subtitle", "badge", "badge_tone"],
    )?;
    let mut ids = HashSet::new();
    if let Some(blocks) = spec.get("blocks") {
        check_blocks(blocks, template, &mut ids, 0)?;
    }
    if let Some(sections) = spec.get("sections") {
        for section in array(sections)? {
            text_fields(section, &["id", "title", "subtitle"])?;
            check_blocks(&section["blocks"], template, &mut ids, 0)?;
        }
    }
    Ok(())
}

fn check_blocks<'a>(
    blocks: &'a Value,
    template: bool,
    ids: &mut HashSet<&'a str>,
    depth: usize,
) -> Check {
    if depth > 12 {
        return Err("native UI layout is nested too deeply".into());
    }
    for block in array(blocks)? {
        if let Some(id) = block.get("id") {
            let key = text(id)?;
            if key.contains("{{") || !ids.insert(key) {
                return Err("block ids must be stable and unique".into());
            }
        }
        for flag in ["expanded", "dense", "filterable", "sortable"] {
            if block
                .get(flag)
                .is_some_and(|v| !v.is_boolean() && !placeholder(v, template))
            {
                return Err(format!("{flag} must be a boolean"));
            }
        }
        if !block.is_object() {
            return Err("expected a block object".into());
        }
        text_fields(
            block,
            &[
                "type",
                "title",
                "subtitle",
                "body",
                "text",
                "badge",
                "badge_tone",
                "style",
                "tone",
                "icon",
                "placeholder",
            ],
        )?;
        if block
            .get("columns")
            .is_some_and(|v| !placeholder(v, template) && v.as_i64().is_none())
        {
            return Err("columns must be an integer".into());
        }
        let kind = block.get("type").map(text).transpose()?.unwrap_or("card");
        if kind == "chart"
            && let Some(style) = block.get("style")
            && !placeholder(style, template)
            && !matches!(style.as_str(), Some("bar" | "bars" | "line" | "sparkline"))
        {
            return Err("unsupported chart style".into());
        }
        match kind {
            "tabs" | "split" | "columns" => {
                let panes = array(&block["items"])?;
                if panes.is_empty() {
                    return Err("expected one or more panes".into());
                }
                let mut tabs = HashSet::new();
                for pane in panes {
                    text_fields(pane, &["id", "title", "subtitle"])?;
                    if kind == "tabs" {
                        text(&pane["title"])?;
                        let id = text(&pane["id"])?;
                        if id.contains("{{") || !tabs.insert(id) {
                            return Err("tab ids must be stable and unique".into());
                        }
                    }
                    check_blocks(&pane["blocks"], template, ids, depth + 1)?;
                }
            }
            "collapsible" => check_blocks(&block["blocks"], template, ids, depth + 1)?,
            "table" => {
                let headers = &block["headers"];
                if !placeholder(headers, template)
                    && (cells(headers)?.is_empty()
                        || cells(headers)?.iter().any(|c| !c.is_string()))
                {
                    return Err("expected table headers".into());
                }
                if !placeholder(&block["rows"], template) {
                    for row in array(&block["rows"])? {
                        if placeholder(row, template) {
                            continue;
                        }
                        let count = cells(row)?.len();
                        if headers.as_array().is_some_and(|h| count != h.len()) {
                            return Err("table row width differs from headers".into());
                        }
                    }
                }
            }
            "metrics" | "kpi" | "stats" | "progress" | "gauges" | "chart" | "bars"
            | "sparkline" | "list" | "rows" | "kv" | "key_value" | "timeline" | "pills"
            | "tags" | "status" | "actions" | "buttons" => {
                if !placeholder(&block["items"], template) {
                    for item in array(&block["items"])? {
                        check_item(kind, item, template)?;
                    }
                }
            }
            "markdown" | "code" | "diff" if !block["body"].is_string() => {
                return Err("expected body text".into());
            }
            "card" | "header" | "code" | "diff" | "markdown" | "divider" | "filter_bar" => {}
            _ => return Err("unknown native UI block type".into()),
        }
    }
    Ok(())
}

fn cells(v: &Value) -> Result<&[Value], String> {
    let a = array(v)?;
    if a.iter()
        .any(|cell| cell.is_array() || cell.is_object() || cell.is_null())
    {
        return Err("table cells must be scalars".into());
    }
    Ok(a)
}

fn check_item(kind: &str, item: &Value, template: bool) -> Check {
    if !item.is_object() {
        return Err("expected item object".into());
    }
    text_fields(
        item,
        &[
            "title", "subtitle", "label", "tone", "delta", "icon", "detail", "badge", "style",
        ],
    )?;
    if let Some(max) = item.get("max")
        && !max.is_number()
        && !placeholder(max, template)
    {
        return Err("expected numeric progress maximum".into());
    }
    if matches!(kind, "metrics" | "kpi" | "stats" | "kv" | "key_value")
        && !matches!(
            item["value"],
            Value::Number(_) | Value::String(_) | Value::Bool(_)
        )
    {
        return Err("expected metric value".into());
    }
    match kind {
        "list" | "rows" | "timeline" => {
            text(&item["title"])?;
        }
        _ => {
            text(&item["label"])?;
        }
    }
    if matches!(kind, "chart" | "bars" | "sparkline" | "progress" | "gauges")
        && !item["value"].is_number()
        && !placeholder(&item["value"], template)
    {
        return Err("expected numeric chart or progress value".into());
    }
    if let Some(action) = item.get("action") {
        if matches!(kind, "kv" | "key_value") {
            return Err("key/value rows are read-only, use a list for row actions".into());
        }
        check_action(action, template)?;
    } else if matches!(kind, "actions" | "buttons") {
        return Err("missing button action".into());
    }
    Ok(())
}

fn check_action(action: &Value, template: bool) -> Check {
    if !action.is_object() {
        return Err("invalid native action".into());
    }
    text_fields(action, &["type", "id", "session", "text", "url"])?;
    if action.get("url").is_some() && action["type"] != "open_url" {
        return Err("URL requires an open_url action".into());
    }
    match action
        .get("type")
        .map(text)
        .transpose()?
        .unwrap_or("action")
    {
        "open_chat" => {
            text(&action["session"])?;
        }
        "send_agent" => {
            text(&action["session"])?;
            text(&action["text"])?;
        }
        "refresh" => {}
        "action" => {
            text(&action["id"])?;
        }
        "open_url" => {
            if !placeholder(&action["url"], template) {
                let url = text(&action["url"])?;
                if !url::Url::parse(url).is_ok_and(|u| {
                    matches!(u.scheme(), "http" | "https")
                        && u.has_host()
                        && u.username().is_empty()
                        && u.password().is_none()
                }) {
                    return Err("expected web URL".into());
                }
            }
        }
        _ => return Err("unknown native action".into()),
    }
    if let Some(payload) = action.get("payload")
        && !placeholder(payload, template)
        && !payload.as_object().is_some_and(|p| {
            p.values()
                .all(|v| v.is_string() || v.is_boolean() || v.is_number())
        })
    {
        return Err("expected flat action payload".into());
    }
    Ok(())
}

/// Walk the rendered controls, never other JSON (metadata, code samples or raw data).
pub(super) fn offers_action(spec: &Value, name: &str, args: &Value) -> bool {
    fn blocks(v: &Value, name: &str, args: &Value) -> bool {
        v.as_array().is_some_and(|a| {
            a.iter().any(|block| match block["type"].as_str() {
                Some("collapsible") => blocks(&block["blocks"], name, args),
                Some("tabs" | "split" | "columns") => groups(&block["items"], name, args),
                Some("list" | "rows" | "timeline" | "actions" | "buttons") => {
                    block["items"].as_array().is_some_and(|items| {
                        items.iter().any(|item| {
                            let action = &item["action"];
                            action["type"].as_str().unwrap_or("action") == "action"
                                && action["id"].as_str() == Some(name)
                                && action.get("payload").map_or_else(
                                    || args.as_object().is_some_and(|v| v.is_empty()),
                                    |v| v == args,
                                )
                        })
                    })
                }
                _ => false,
            })
        })
    }
    fn groups(v: &Value, name: &str, args: &Value) -> bool {
        v.as_array().is_some_and(|groups| {
            groups
                .iter()
                .any(|group| blocks(&group["blocks"], name, args))
        })
    }
    blocks(&spec["blocks"], name, args) || groups(&spec["sections"], name, args)
}
