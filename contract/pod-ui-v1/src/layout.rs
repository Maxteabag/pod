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

/// Validates a media source URL/path for `image`, `audio`, and `video` blocks.
/// Allows `https://` URLs without embedded credentials, safe dashboard-relative
/// `assets/...` paths, and Host-relative `/dashboards/{id}/assets/...` or
/// `/media/...` paths. Rejects `javascript:`, `file:`, `data:`, `http:`, `//`,
/// backslashes, control characters, and `..` traversal.
pub(crate) fn is_safe_media_src(raw: &str) -> bool {
    let s = raw.trim();
    if s.is_empty() || s.bytes().any(|b| b < 0x20 || b == 0x7f) || s.contains('\\') {
        return false;
    }
    let lower = s.to_ascii_lowercase();
    if lower.contains("%2e%2e") || lower.contains("%2f..") || lower.contains("..%2f") {
        return false;
    }
    if lower.starts_with("https://") {
        return url::Url::parse(s).is_ok_and(|u| {
            u.scheme() == "https"
                && u.has_host()
                && u.username().is_empty()
                && u.password().is_none()
        });
    }
    if s.starts_with("//") || s.contains(':') {
        return false;
    }
    let path_only = s.split(['?', '#']).next().unwrap_or(s);
    if path_only.split('/').any(|seg| seg == "..") {
        return false;
    }
    if let Some(rest) = path_only.strip_prefix("/dashboards/") {
        let Some((dash_id, tail)) = rest.split_once("/assets/") else {
            return false;
        };
        return !dash_id.is_empty()
            && dash_id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
            && !tail.is_empty()
            && !tail.starts_with('/');
    }
    if let Some(rest) = path_only.strip_prefix("/media/") {
        return !rest.is_empty() && !rest.starts_with('/');
    }
    if let Some(rest) = path_only.strip_prefix("assets/") {
        return !rest.is_empty() && !rest.starts_with('/');
    }
    false
}

const MAX_INLINE_DRILL_DEPTH: usize = 3;

fn normalize_action_obj(action: &mut serde_json::Map<String, Value>, depth: usize) -> Check {
    if let Some(inner) = action.get_mut("action").and_then(Value::as_object_mut) {
        return normalize_action_obj(inner, depth);
    }
    if !action.contains_key("type") && action.contains_key("id") {
        action.insert("type".into(), Value::String("action".into()));
    }
    if action.get("type").and_then(Value::as_str) == Some("drill_down")
        && let Some(sub) = action.get_mut("spec")
        && sub.is_object()
    {
        if depth >= MAX_INLINE_DRILL_DEPTH {
            return Err("inline drill_down spec nesting cannot exceed 3 levels".into());
        }
        normalize_with_depth(sub, depth + 1)?;
    }
    Ok(())
}

/// Normalize only known containers. Never reinterpret payload data,
/// sample text or action arguments as additional children.
pub(super) fn normalize(spec: &mut Value) -> Check {
    normalize_with_depth(spec, 0)
}

fn normalize_with_depth(spec: &mut Value, drill_depth: usize) -> Check {
    fn children(nodes: &mut Value, depth: usize, drill_depth: usize) -> Check {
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
                            if let Some(title) = row.remove("title")
                                && !row.contains_key("key")
                            {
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
                Some("tabs") => {
                    if obj.contains_key("tabs") && obj.contains_key("items") {
                        return Err("supply either tabs or items".into());
                    }
                    let key = if obj.contains_key("tabs") {
                        "tabs"
                    } else {
                        "items"
                    };
                    if let Some(items) = obj.get_mut(key).and_then(Value::as_array_mut) {
                        for item in items {
                            if let Some(inner) = item.get_mut("blocks") {
                                children(inner, depth + 1, drill_depth)?;
                            }
                        }
                    }
                    None
                }
                Some("split" | "columns") => {
                    if let Some(items) = obj.get_mut("items").and_then(Value::as_array_mut) {
                        for item in items {
                            if let Some(inner) = item.get_mut("blocks") {
                                children(inner, depth + 1, drill_depth)?;
                            }
                        }
                    }
                    None
                }
                Some("collapsible" | "disclosure") => {
                    if let Some(inner) = obj.get_mut("blocks") {
                        children(inner, depth + 1, drill_depth)?;
                    }
                    None
                }
                Some("grid") => {
                    if !obj.contains_key("blocks")
                        && let Some(items) = obj.remove("items")
                    {
                        let flattened = if let Some(arr) = items.as_array() {
                            let mut out = Vec::new();
                            for entry in arr {
                                if let Some(inner) = entry.get("blocks").and_then(Value::as_array) {
                                    out.extend(inner.iter().cloned());
                                } else {
                                    out.push(entry.clone());
                                }
                            }
                            Value::Array(out)
                        } else {
                            items
                        };
                        obj.insert("blocks".into(), flattened);
                    }
                    if let Some(inner) = obj.get_mut("blocks") {
                        children(inner, depth + 1, drill_depth)?;
                    }
                    None
                }
                Some("input") => {
                    if let Some(sub) = obj.remove("submit_label") {
                        obj.entry("button_label").or_insert(sub);
                    }
                    None
                }
                Some("hero") => {
                    for key in ["primary_action", "secondary_action"] {
                        if let Some(act) = obj.get_mut(key).and_then(Value::as_object_mut) {
                            normalize_action_obj(act, drill_depth)?;
                        }
                    }
                    None
                }
                Some("image") => {
                    if let Some(act) = obj.get_mut("action").and_then(Value::as_object_mut) {
                        normalize_action_obj(act, drill_depth)?;
                    }
                    Some(("url", "src"))
                }
                Some("audio" | "video") => Some(("url", "src")),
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
                    if let Some(action) = item.get_mut("action").and_then(Value::as_object_mut) {
                        normalize_action_obj(action, drill_depth)?;
                    }
                }
            }
        }
        Ok(())
    }
    if let Some(nodes) = spec.get_mut("blocks") {
        children(nodes, 0, drill_depth)?;
    }
    if let Some(sections) = spec.get_mut("sections").and_then(Value::as_array_mut) {
        for section in sections {
            if let Some(nodes) = section.get_mut("blocks") {
                children(nodes, 0, drill_depth)?;
            }
        }
    }
    Ok(())
}

pub(super) fn validate(spec: &Value, template: bool) -> Check {
    validate_with_depth(spec, template, 0)
}

fn validate_with_depth(spec: &Value, template: bool, drill_depth: usize) -> Check {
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
    if let Some(count) = spec["header"].get("badge_count")
        && !placeholder(count, template)
        && count.as_u64().is_none_or(|n| n > u32::MAX as u64)
    {
        return Err("header.badge_count must be a non-negative integer".into());
    }
    let mut ids = HashSet::new();
    if let Some(blocks) = spec.get("blocks") {
        check_blocks(blocks, template, &mut ids, 0, 0, drill_depth)?;
    }
    if let Some(sections) = spec.get("sections") {
        for section in array(sections)? {
            text_fields(section, &["id", "title", "subtitle"])?;
            check_blocks(&section["blocks"], template, &mut ids, 0, 0, drill_depth)?;
        }
    }
    Ok(())
}

fn check_blocks<'a>(
    blocks: &'a Value,
    template: bool,
    ids: &mut HashSet<&'a str>,
    depth: usize,
    grid_depth: usize,
    drill_depth: usize,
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
        for flag in ["expanded", "dense", "filterable", "sortable", "copyable"] {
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
                "eyebrow",
                "unit",
                "language",
                "code",
                "label",
                "button_label",
                "submit_label",
                "action_id",
                "payload_key",
                "selected",
                "src",
                "url",
                "alt",
                "caption",
                "poster",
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
            && !matches!(
                style.as_str(),
                Some("bar" | "bars" | "horizontal_bars" | "line" | "sparkline")
            )
        {
            return Err("unsupported chart style".into());
        }
        match kind {
            "hero" => {
                if !placeholder(&block["title"], template) {
                    text(&block["title"])?;
                }
                for key in ["primary_action", "secondary_action"] {
                    if let Some(act) = block.get(key) {
                        check_hero_action(act, template, drill_depth)?;
                    }
                }
            }
            "grid" => {
                if grid_depth + 1 > 2 {
                    return Err("grid nesting depth cannot exceed 2".into());
                }
                if let Some(cols) = block.get("columns")
                    && !placeholder(cols, template)
                    && !matches!(cols.as_i64(), Some(2 | 3))
                {
                    return Err("grid columns must be 2 or 3".into());
                }
                check_blocks(
                    &block["blocks"],
                    template,
                    ids,
                    depth + 1,
                    grid_depth + 1,
                    drill_depth,
                )?;
            }
            "disclosure" => {
                if !placeholder(&block["title"], template) {
                    text(&block["title"])?;
                }
                check_blocks(
                    &block["blocks"],
                    template,
                    ids,
                    depth + 1,
                    grid_depth,
                    drill_depth,
                )?;
            }
            "tabs" => {
                if block.get("tabs").is_some() && block.get("items").is_some() {
                    return Err("supply either tabs or items".into());
                }
                let panes = array(block.get("tabs").unwrap_or(&block["items"]))?;
                if panes.is_empty() {
                    return Err("expected one or more panes".into());
                }
                let mut tabs = HashSet::new();
                for pane in panes {
                    text_fields(pane, &["id", "title", "label", "subtitle", "badge"])?;
                    if pane
                        .get("label")
                        .and_then(Value::as_str)
                        .is_none_or(|s| s.trim().is_empty())
                    {
                        text(&pane["title"])?;
                    }
                    let id = text(&pane["id"])?;
                    if id.contains("{{") || !tabs.insert(id) {
                        return Err("tab ids must be stable and unique".into());
                    }
                    check_blocks(
                        &pane["blocks"],
                        template,
                        ids,
                        depth + 1,
                        grid_depth,
                        drill_depth,
                    )?;
                }
                if let Some(sel) = block.get("selected")
                    && !placeholder(sel, template)
                    && let Some(s) = sel.as_str()
                    && !s.is_empty()
                    && !tabs.contains(s)
                {
                    return Err("selected tab id does not match any tab".into());
                }
            }
            "split" | "columns" => {
                let panes = array(&block["items"])?;
                if panes.is_empty() {
                    return Err("expected one or more panes".into());
                }
                for pane in panes {
                    text_fields(pane, &["id", "title", "subtitle"])?;
                    check_blocks(
                        &pane["blocks"],
                        template,
                        ids,
                        depth + 1,
                        grid_depth,
                        drill_depth,
                    )?;
                }
            }
            "collapsible" => check_blocks(
                &block["blocks"],
                template,
                ids,
                depth + 1,
                grid_depth,
                drill_depth,
            )?,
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
                        check_item(kind, item, template, drill_depth)?;
                    }
                }
            }
            "code" => {
                if !block["code"].is_string() && !block["body"].is_string() {
                    return Err("expected code or body text".into());
                }
                if let Some(ml) = block.get("max_lines")
                    && !placeholder(ml, template)
                    && ml.as_u64().is_none_or(|n| n == 0)
                {
                    return Err("code max_lines must be a positive integer".into());
                }
            }
            "input" => {
                if !block["placeholder"].is_string() {
                    return Err("expected input placeholder".into());
                }
                if !placeholder(&block["action_id"], template) {
                    text(&block["action_id"])?;
                }
            }
            "markdown" | "diff" if !block["body"].is_string() => {
                return Err("expected body text".into());
            }
            "image" => {
                if block.get("src").is_some() && block.get("url").is_some() {
                    return Err("supply either src or url".into());
                }
                let src_val = block
                    .get("src")
                    .or_else(|| block.get("url"))
                    .unwrap_or(&Value::Null);
                if !placeholder(src_val, template) {
                    let s = text(src_val)?;
                    if !is_safe_media_src(s) {
                        return Err("image src must be a safe assets/... path, /dashboards/{id}/assets/... path, or https:// URL".into());
                    }
                }
                for num_key in ["aspect_ratio", "height"] {
                    if let Some(v) = block.get(num_key)
                        && !v.is_null()
                        && !placeholder(v, template)
                        && !v.as_f64().is_some_and(|n| n.is_finite() && n > 0.0)
                    {
                        return Err(format!("image {num_key} must be a positive number"));
                    }
                }
                if let Some(action) = block.get("action") {
                    check_action(action, template, drill_depth)?;
                }
            }
            "audio" => {
                if block.get("src").is_some() && block.get("url").is_some() {
                    return Err("supply either src or url".into());
                }
                let src_val = block
                    .get("src")
                    .or_else(|| block.get("url"))
                    .unwrap_or(&Value::Null);
                if !placeholder(src_val, template) {
                    let s = text(src_val)?;
                    if !is_safe_media_src(s) {
                        return Err("audio src must be a safe assets/... path, /dashboards/{id}/assets/... path, or https:// URL".into());
                    }
                }
                if let Some(v) = block.get("duration_sec")
                    && !v.is_null()
                    && !placeholder(v, template)
                    && !v.as_f64().is_some_and(|n| n.is_finite() && n >= 0.0)
                {
                    return Err("audio duration_sec must be a non-negative number".into());
                }
            }
            "video" => {
                if block.get("src").is_some() && block.get("url").is_some() {
                    return Err("supply either src or url".into());
                }
                let src_val = block
                    .get("src")
                    .or_else(|| block.get("url"))
                    .unwrap_or(&Value::Null);
                if !placeholder(src_val, template) {
                    let s = text(src_val)?;
                    if !is_safe_media_src(s) {
                        return Err("video src must be a safe assets/... path, /dashboards/{id}/assets/... path, or https:// URL".into());
                    }
                }
                if let Some(poster) = block.get("poster")
                    && !poster.is_null()
                    && !placeholder(poster, template)
                {
                    let p = poster.as_str().unwrap_or("");
                    if !p.trim().is_empty() && !is_safe_media_src(p) {
                        return Err("video poster must be a safe assets/... path, /dashboards/{id}/assets/... path, or https:// URL".into());
                    }
                }
                if let Some(v) = block.get("aspect_ratio")
                    && !v.is_null()
                    && !placeholder(v, template)
                    && !v.as_f64().is_some_and(|n| n.is_finite() && n > 0.0)
                {
                    return Err("video aspect_ratio must be a positive number".into());
                }
            }
            "card" | "header" | "diff" | "markdown" | "divider" | "filter_bar" => {}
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

fn check_item(kind: &str, item: &Value, template: bool, drill_depth: usize) -> Check {
    if !item.is_object() {
        return Err("expected item object".into());
    }
    text_fields(
        item,
        &[
            "title", "subtitle", "label", "key", "time", "tone", "delta", "icon", "detail",
            "badge", "style",
        ],
    )?;
    if let Some(copyable) = item.get("copyable")
        && !copyable.is_boolean()
        && !placeholder(copyable, template)
    {
        return Err("copyable must be a boolean".into());
    }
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
        "kv" | "key_value" => {
            if item
                .get("key")
                .and_then(Value::as_str)
                .is_none_or(|s| s.trim().is_empty())
            {
                text(&item["label"])?;
            }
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
        check_action(action, template, drill_depth)?;
    } else if matches!(kind, "actions" | "buttons") {
        return Err("missing button action".into());
    }
    Ok(())
}

fn check_hero_action(action: &Value, template: bool, drill_depth: usize) -> Check {
    if !action.is_object() {
        return Err("invalid native action".into());
    }
    if let Some(inner) = action.get("action") {
        text_fields(action, &["label", "icon", "style"])?;
        return check_action(inner, template, drill_depth);
    }
    text_fields(action, &["label", "icon", "style"])?;
    check_action(action, template, drill_depth)
}

fn check_action(action: &Value, template: bool, drill_depth: usize) -> Check {
    if !action.is_object() {
        return Err("invalid native action".into());
    }
    text_fields(
        action,
        &["type", "id", "session", "text", "url", "title", "action_id"],
    )?;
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
        "drill_down" => {
            if !placeholder(&action["title"], template) {
                text(&action["title"])?;
            }
            let has_spec = action.get("spec").is_some_and(|v| !v.is_null());
            let has_action = action.get("action_id").is_some_and(|v| !v.is_null());
            if !has_spec && !has_action {
                return Err("drill_down requires inline spec or action_id".into());
            }
            if has_action && !placeholder(&action["action_id"], template) {
                text(&action["action_id"])?;
            }
            if let Some(sub) = action.get("spec").filter(|v| !v.is_null())
                && !placeholder(sub, template)
            {
                if drill_depth >= MAX_INLINE_DRILL_DEPTH {
                    return Err("inline drill_down spec nesting cannot exceed 3 levels".into());
                }
                validate_with_depth(sub, template, drill_depth + 1)?;
            }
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
    fn matches_action(action: &Value, name: &str, args: &Value) -> bool {
        let actual = action
            .get("action")
            .filter(|v| v.is_object())
            .unwrap_or(action);
        let kind = actual["type"].as_str().unwrap_or("action");
        if kind == "drill_down" {
            let direct = actual["action_id"].as_str() == Some(name)
                && actual.get("payload").map_or_else(
                    || args.as_object().is_some_and(|v| v.is_empty()),
                    |v| v == args,
                );
            let nested = actual
                .get("spec")
                .filter(|v| v.is_object())
                .is_some_and(|sub| offers_action(sub, name, args));
            return direct || nested;
        }
        kind == "action"
            && actual["id"].as_str() == Some(name)
            && actual.get("payload").map_or_else(
                || args.as_object().is_some_and(|v| v.is_empty()),
                |v| v == args,
            )
    }
    fn blocks(v: &Value, name: &str, args: &Value) -> bool {
        v.as_array().is_some_and(|a| {
            a.iter().any(|block| match block["type"].as_str() {
                Some("collapsible" | "disclosure" | "grid") => blocks(&block["blocks"], name, args),
                Some("tabs") => groups(block.get("tabs").unwrap_or(&block["items"]), name, args),
                Some("split" | "columns") => groups(&block["items"], name, args),
                Some("hero") => ["primary_action", "secondary_action"]
                    .iter()
                    .filter_map(|k| block.get(*k))
                    .any(|act| matches_action(act, name, args)),
                Some("image") => block
                    .get("action")
                    .is_some_and(|act| matches_action(act, name, args)),
                Some("input") => {
                    block["action_id"].as_str() == Some(name)
                        && args.as_object().is_some_and(|m| {
                            let key = block
                                .get("payload_key")
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                                .unwrap_or("text");
                            m.len() == 1 && m.get(key).is_some_and(Value::is_string)
                        })
                }
                Some("list" | "rows" | "timeline" | "actions" | "buttons") => {
                    block["items"].as_array().is_some_and(|items| {
                        items
                            .iter()
                            .any(|item| matches_action(&item["action"], name, args))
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
