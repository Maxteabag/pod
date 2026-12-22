//! Structured compiler diagnostics for `pod_ui_v1` and `pod_ui_v2` specs.
//!
//! Returns actionable `(path, code, message, hint)` entries so agents and
//! validation loops can repair a spec in one pass without guessing.
use super::{
    Definition, MAX_SPEC_BYTES, RESERVED_BUILTIN_TYPE_IDS, bind, is_supported_schema,
    is_valid_field_key, is_valid_slug,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashSet;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Diagnostic {
    pub path: String,
    pub code: String,
    pub message: String,
    pub hint: String,
}

impl Diagnostic {
    pub fn new(
        path: impl Into<String>,
        code: impl Into<String>,
        message: impl Into<String>,
        hint: impl Into<String>,
    ) -> Self {
        Self {
            path: path.into(),
            code: code.into(),
            message: message.into(),
            hint: hint.into(),
        }
    }
}

fn push(
    out: &mut Vec<Diagnostic>,
    path: impl Into<String>,
    code: &str,
    message: impl Into<String>,
    hint: impl Into<String>,
) {
    out.push(Diagnostic::new(path, code, message, hint));
}

fn is_placeholder(v: &Value, template: bool) -> bool {
    template && v.as_str().and_then(bind::exact).is_some()
}

fn check_opt_text(out: &mut Vec<Diagnostic>, obj: &Map<String, Value>, base: &str, keys: &[&str]) {
    for &key in keys {
        if let Some(v) = obj.get(key)
            && !v.is_null()
            && !v.is_string()
        {
            push(
                out,
                format!("{base}.{key}"),
                "EXPECTED_STRING",
                format!("`{key}` must be a string"),
                format!("Change `{key}` to a quoted string or remove it."),
            );
        }
    }
}

fn check_req_text(
    out: &mut Vec<Diagnostic>,
    obj: &Map<String, Value>,
    base: &str,
    key: &str,
    hint: &str,
) {
    match obj.get(key).and_then(Value::as_str) {
        Some(s) if !s.trim().is_empty() => {}
        _ => push(
            out,
            format!("{base}.{key}"),
            "MISSING_REQUIRED_FIELD",
            format!("`{key}` must be a non-empty string"),
            hint,
        ),
    }
}

fn check_tokens(v: &Value, path: &str, out: &mut Vec<Diagnostic>) {
    match v {
        Value::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                check_tokens(item, &format!("{path}[{i}]"), out);
            }
        }
        Value::Object(map) => {
            for (k, val) in map {
                check_tokens(val, &format!("{path}.{k}"), out);
            }
        }
        Value::String(s) => {
            if let Err(err) = bind::check(v) {
                push(
                    out,
                    path,
                    "INVALID_TEMPLATE_TOKEN",
                    format!("{err} in \"{s}\""),
                    "Use lowercase snake_case inside `{{key}}` or escape literal braces as `\\{{`.",
                );
            }
        }
        _ => {}
    }
}

const MAX_INLINE_DRILL_DEPTH: usize = 3;

fn check_action_diag(
    out: &mut Vec<Diagnostic>,
    action: &Value,
    path: &str,
    template: bool,
    allow_wrapper: bool,
    drill_depth: usize,
) {
    let Some(obj) = action.as_object() else {
        push(
            out,
            path,
            "INVALID_ACTION",
            "action must be an object",
            "Supply an object such as `{\"type\":\"refresh\"}` or `{\"type\":\"action\",\"id\":\"run\"}`.",
        );
        return;
    };
    if allow_wrapper && let Some(inner) = obj.get("action") {
        check_opt_text(out, obj, path, &["label", "icon", "style"]);
        check_action_diag(
            out,
            inner,
            &format!("{path}.action"),
            template,
            false,
            drill_depth,
        );
        return;
    }
    check_opt_text(
        out,
        obj,
        path,
        &[
            "type",
            "id",
            "session",
            "text",
            "url",
            "label",
            "icon",
            "style",
            "title",
            "action_id",
        ],
    );
    if obj.get("url").is_some() && obj.get("type").and_then(Value::as_str) != Some("open_url") {
        push(
            out,
            format!("{path}.url"),
            "INVALID_ACTION_URL",
            "`url` is only valid when `type` is `open_url`",
            "Set `\"type\": \"open_url\"` or remove `url`.",
        );
    }
    let kind = obj.get("type").and_then(Value::as_str).unwrap_or("action");
    match kind {
        "refresh" => {}
        "action" => check_req_text(
            out,
            obj,
            path,
            "id",
            "Provide a non-empty action `id` (e.g. `\"id\": \"deploy\"`).",
        ),
        "drill_down" => {
            if !obj
                .get("title")
                .is_some_and(|v| is_placeholder(v, template))
            {
                check_req_text(
                    out,
                    obj,
                    path,
                    "title",
                    "Provide a breadcrumb `title` for the `drill_down` destination.",
                );
            }
            let has_spec = obj.get("spec").is_some_and(|v| !v.is_null());
            let has_action = obj.get("action_id").is_some_and(|v| !v.is_null());
            if !has_spec && !has_action {
                push(
                    out,
                    path,
                    "MISSING_REQUIRED_FIELD",
                    "`drill_down` requires either an inline `spec` or an on-demand `action_id`",
                    "Provide `\"spec\": {\"blocks\": [...]}` for instant drill-down or `\"action_id\": \"...\"` for on-demand loading.",
                );
            }
            if has_action
                && !obj
                    .get("action_id")
                    .is_some_and(|v| is_placeholder(v, template))
            {
                check_req_text(
                    out,
                    obj,
                    path,
                    "action_id",
                    "Provide a non-empty `action_id` string.",
                );
            }
            if let Some(sub) = obj.get("spec").filter(|v| !v.is_null())
                && !is_placeholder(sub, template)
            {
                if drill_depth >= MAX_INLINE_DRILL_DEPTH {
                    push(
                        out,
                        format!("{path}.spec"),
                        "DRILL_DOWN_MAX_DEPTH",
                        "inline `drill_down` spec nesting cannot exceed 3 levels",
                        "Use `action_id` + `payload` for on-demand drill-down beyond 3 inline levels.",
                    );
                } else {
                    validate_layout(sub, &format!("{path}.spec"), template, drill_depth + 1, out);
                }
            }
        }
        "open_chat" => check_req_text(
            out,
            obj,
            path,
            "session",
            "Provide the target agent `session` slug.",
        ),
        "send_agent" => {
            check_req_text(
                out,
                obj,
                path,
                "session",
                "Provide the target agent `session` slug.",
            );
            check_req_text(out, obj, path, "text", "Provide the prompt `text` to send.");
        }
        "open_url" => {
            if let Some(raw) = obj.get("url") {
                if !is_placeholder(raw, template) {
                    let valid = raw.as_str().is_some_and(|u| {
                        url::Url::parse(u).is_ok_and(|p| {
                            matches!(p.scheme(), "http" | "https")
                                && p.has_host()
                                && p.username().is_empty()
                                && p.password().is_none()
                        })
                    });
                    if !valid {
                        push(
                            out,
                            format!("{path}.url"),
                            "INVALID_ACTION_URL",
                            "open_url requires a valid http:// or https:// URL without credentials",
                            "Use a full `https://example.com/...` URL.",
                        );
                    }
                }
            } else {
                push(
                    out,
                    format!("{path}.url"),
                    "MISSING_REQUIRED_FIELD",
                    "open_url requires `url`",
                    "Add `\"url\": \"https://...\"`.",
                );
            }
        }
        other => push(
            out,
            format!("{path}.type"),
            "UNKNOWN_ACTION_TYPE",
            format!("unknown action type `{other}`"),
            "Use one of: `refresh`, `action`, `drill_down`, `open_chat`, `send_agent`, `open_url`.",
        ),
    }
    if let Some(payload) = obj.get("payload")
        && !is_placeholder(payload, template)
        && !payload.as_object().is_some_and(|m| {
            m.values()
                .all(|v| v.is_string() || v.is_boolean() || v.is_number())
        })
    {
        push(
            out,
            format!("{path}.payload"),
            "INVALID_ACTION_PAYLOAD",
            "action `payload` must be a flat object of strings, numbers, or booleans",
            "Flatten nested objects/arrays in `payload` into scalar key-value pairs.",
        );
    }
}

/// Validate a layout spec (`header` / `blocks` / `sections`) and return all diagnostics.
pub fn validate_spec_diagnostics(spec: &Value, template: bool) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    validate_layout(spec, "$", template, 0, &mut out);
    out
}

fn validate_layout(
    spec: &Value,
    base: &str,
    template: bool,
    drill_depth: usize,
    out: &mut Vec<Diagnostic>,
) {
    let Some(obj) = spec.as_object() else {
        push(
            out,
            base,
            "EXPECTED_OBJECT",
            "layout spec must be a JSON object",
            "Wrap your blocks in `{\"blocks\": [...]}` or `{\"header\": {...}, \"sections\": [...]}`.",
        );
        return;
    };
    if !["header", "blocks", "sections"]
        .iter()
        .any(|k| obj.contains_key(*k))
    {
        push(
            out,
            base,
            "EMPTY_LAYOUT",
            "layout must contain at least one of `header`, `blocks`, or `sections`",
            "Add a `\"blocks\": [...]` array with one or more native UI blocks.",
        );
    }
    if let Some(header) = obj.get("header")
        && !is_placeholder(header, template)
    {
        if let Some(h) = header.as_object() {
            check_opt_text(
                out,
                h,
                &format!("{base}.header"),
                &["title", "subtitle", "badge", "badge_tone"],
            );
            if let Some(count) = h.get("badge_count")
                && !is_placeholder(count, template)
                && count.as_u64().is_none_or(|n| n > u32::MAX as u64)
            {
                push(
                    out,
                    format!("{base}.header.badge_count"),
                    "INVALID_BADGE_COUNT",
                    "`header.badge_count` must be a non-negative 32-bit integer",
                    "Set `badge_count` to an integer >= 0 (e.g. `3`).",
                );
            }
        } else {
            push(
                out,
                format!("{base}.header"),
                "EXPECTED_OBJECT",
                "`header` must be an object",
                "Use `{\"title\": \"...\", \"subtitle\": \"...\", \"badge\": \"...\"}`.",
            );
        }
    }
    let mut ids = HashSet::new();
    if let Some(blocks) = obj.get("blocks") {
        check_blocks_diag(
            blocks,
            &format!("{base}.blocks"),
            template,
            &mut ids,
            0,
            0,
            drill_depth,
            out,
        );
    }
    if let Some(sections) = obj.get("sections") {
        if let Some(arr) = sections.as_array() {
            for (i, section) in arr.iter().enumerate() {
                let sp = format!("{base}.sections[{i}]");
                if let Some(so) = section.as_object() {
                    check_opt_text(out, so, &sp, &["id", "title", "subtitle"]);
                    if let Some(b) = so.get("blocks") {
                        check_blocks_diag(
                            b,
                            &format!("{sp}.blocks"),
                            template,
                            &mut ids,
                            0,
                            0,
                            drill_depth,
                            out,
                        );
                    } else {
                        push(
                            out,
                            format!("{sp}.blocks"),
                            "MISSING_REQUIRED_FIELD",
                            "section is missing `blocks` array",
                            "Add `\"blocks\": [...]` to each section.",
                        );
                    }
                } else {
                    push(
                        out,
                        sp,
                        "EXPECTED_OBJECT",
                        "section must be an object",
                        "Use `{\"title\": \"...\", \"blocks\": [...]}`.",
                    );
                }
            }
        } else {
            push(
                out,
                format!("{base}.sections"),
                "EXPECTED_ARRAY",
                "`sections` must be an array",
                "Provide a list of `{title, blocks}` section objects.",
            );
        }
    }
}

fn check_blocks_diag<'a>(
    blocks: &'a Value,
    path: &str,
    template: bool,
    ids: &mut HashSet<&'a str>,
    depth: usize,
    grid_depth: usize,
    drill_depth: usize,
    out: &mut Vec<Diagnostic>,
) {
    if depth > 12 {
        push(
            out,
            path,
            "MAX_DEPTH_EXCEEDED",
            "native UI layout is nested too deeply (max 12)",
            "Flatten deeply nested containers so the tree stays within 12 levels.",
        );
        return;
    }
    let Some(arr) = blocks.as_array() else {
        push(
            out,
            path,
            "EXPECTED_ARRAY",
            "expected a `blocks` array",
            "Provide a JSON array of block objects: `[{\"type\": \"card\", \"body\": \"...\"}]`.",
        );
        return;
    };
    for (i, block) in arr.iter().enumerate() {
        let bp = format!("{path}[{i}]");
        let Some(obj) = block.as_object() else {
            push(
                out,
                bp,
                "EXPECTED_OBJECT",
                "block must be a JSON object",
                "Each entry in `blocks` must be an object with a `type` field.",
            );
            continue;
        };
        if let Some(id_val) = obj.get("id") {
            match id_val.as_str().filter(|s| !s.trim().is_empty()) {
                Some(key) if !key.contains("{{") => {
                    if !ids.insert(key) {
                        push(
                            out,
                            format!("{bp}.id"),
                            "DUPLICATE_ID",
                            format!("duplicate block id `{key}`"),
                            "Give each interactive block a unique, static `id`.",
                        );
                    }
                }
                _ => push(
                    out,
                    format!("{bp}.id"),
                    "INVALID_ID",
                    "block `id` must be a non-empty static string without `{{`",
                    "Use a static identifier like `\"id\": \"workers-table\"`.",
                ),
            }
        }
        for flag in ["expanded", "dense", "filterable", "sortable", "copyable"] {
            if let Some(v) = obj.get(flag)
                && !v.is_boolean()
                && !is_placeholder(v, template)
            {
                push(
                    out,
                    format!("{bp}.{flag}"),
                    "EXPECTED_BOOLEAN",
                    format!("`{flag}` must be a boolean"),
                    format!("Set `\"{flag}\": true` or `false`."),
                );
            }
        }
        check_opt_text(
            out,
            obj,
            &bp,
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
        );
        let kind = obj.get("type").and_then(Value::as_str).unwrap_or("card");
        match kind {
            "hero" => {
                if !obj
                    .get("title")
                    .is_some_and(|v| is_placeholder(v, template))
                {
                    check_req_text(
                        out,
                        obj,
                        &bp,
                        "title",
                        "Add a `\"title\"` string to the `hero` block.",
                    );
                }
                if let Some(act) = obj.get("primary_action") {
                    check_action_diag(
                        out,
                        act,
                        &format!("{bp}.primary_action"),
                        template,
                        true,
                        drill_depth,
                    );
                }
                if let Some(act) = obj.get("secondary_action") {
                    check_action_diag(
                        out,
                        act,
                        &format!("{bp}.secondary_action"),
                        template,
                        true,
                        drill_depth,
                    );
                }
            }
            "grid" => {
                if grid_depth + 1 > 2 {
                    push(
                        out,
                        &bp,
                        "GRID_MAX_DEPTH",
                        "grid nesting depth cannot exceed 2",
                        "Limit nested `grid` blocks to at most 2 levels so narrow layouts stay crisp.",
                    );
                }
                if let Some(cols) = obj.get("columns")
                    && !is_placeholder(cols, template)
                    && !matches!(cols.as_i64(), Some(2 | 3))
                {
                    push(
                        out,
                        format!("{bp}.columns"),
                        "INVALID_COLUMNS",
                        "`grid.columns` must be 2 or 3",
                        "Set `\"columns\": 2` or `\"columns\": 3` (or omit to default to 2).",
                    );
                }
                if let Some(inner) = obj.get("blocks") {
                    check_blocks_diag(
                        inner,
                        &format!("{bp}.blocks"),
                        template,
                        ids,
                        depth + 1,
                        grid_depth + 1,
                        drill_depth,
                        out,
                    );
                } else if let Some(items_val) = obj.get("items")
                    && let Some(items) = items_val.as_array()
                {
                    if items.iter().any(|e| e.get("blocks").is_some()) {
                        for (ii, entry) in items.iter().enumerate() {
                            if let Some(inner) = entry.get("blocks") {
                                check_blocks_diag(
                                    inner,
                                    &format!("{bp}.items[{ii}].blocks"),
                                    template,
                                    ids,
                                    depth + 1,
                                    grid_depth + 1,
                                    drill_depth,
                                    out,
                                );
                            }
                        }
                    } else {
                        check_blocks_diag(
                            items_val,
                            &format!("{bp}.items"),
                            template,
                            ids,
                            depth + 1,
                            grid_depth + 1,
                            drill_depth,
                            out,
                        );
                    }
                } else {
                    push(
                        out,
                        format!("{bp}.blocks"),
                        "MISSING_REQUIRED_FIELD",
                        "`grid` requires a `blocks` array",
                        "Add `\"blocks\": [...]` inside the `grid`.",
                    );
                }
            }
            "disclosure" => {
                if !obj
                    .get("title")
                    .is_some_and(|v| is_placeholder(v, template))
                {
                    check_req_text(
                        out,
                        obj,
                        &bp,
                        "title",
                        "Add a `\"title\"` string to the `disclosure` block.",
                    );
                }
                if let Some(inner) = obj.get("blocks") {
                    check_blocks_diag(
                        inner,
                        &format!("{bp}.blocks"),
                        template,
                        ids,
                        depth + 1,
                        grid_depth,
                        drill_depth,
                        out,
                    );
                } else {
                    push(
                        out,
                        format!("{bp}.blocks"),
                        "MISSING_REQUIRED_FIELD",
                        "`disclosure` requires a `blocks` array",
                        "Add `\"blocks\": [...]` to the `disclosure`.",
                    );
                }
            }
            "collapsible" => {
                if let Some(inner) = obj.get("blocks") {
                    check_blocks_diag(
                        inner,
                        &format!("{bp}.blocks"),
                        template,
                        ids,
                        depth + 1,
                        grid_depth,
                        drill_depth,
                        out,
                    );
                } else {
                    push(
                        out,
                        format!("{bp}.blocks"),
                        "MISSING_REQUIRED_FIELD",
                        "`collapsible` requires a `blocks` array",
                        "Add `\"blocks\": [...]` to the `collapsible`.",
                    );
                }
            }
            "tabs" => {
                let (key, panes_val) = match (obj.get("tabs"), obj.get("items")) {
                    (Some(_), Some(_)) => {
                        push(
                            out,
                            &bp,
                            "CONFLICTING_FIELDS",
                            "`tabs` cannot define both `tabs` and `items`",
                            "Use `tabs` (pod_ui_v2) or `items` (pod_ui_v1), not both.",
                        );
                        continue;
                    }
                    (Some(v), None) => ("tabs", v),
                    (None, Some(v)) => ("items", v),
                    (None, None) => {
                        push(
                            out,
                            format!("{bp}.tabs"),
                            "MISSING_REQUIRED_FIELD",
                            "`tabs` requires a non-empty `tabs` (or `items`) array",
                            "Add `\"tabs\": [{\"id\": \"overview\", \"label\": \"Overview\", \"blocks\": [...]}]`.",
                        );
                        continue;
                    }
                };
                let Some(panes) = panes_val.as_array() else {
                    push(
                        out,
                        format!("{bp}.{key}"),
                        "EXPECTED_ARRAY",
                        format!("`{key}` must be an array"),
                        "Supply an array of tab objects.",
                    );
                    continue;
                };
                if panes.is_empty() {
                    push(
                        out,
                        format!("{bp}.{key}"),
                        "EMPTY_COLLECTION",
                        "`tabs` must contain at least one tab",
                        "Add at least one tab object with `id`, `label`, and `blocks`.",
                    );
                    continue;
                }
                let mut tab_ids = HashSet::new();
                for (ti, pane) in panes.iter().enumerate() {
                    let tp = format!("{bp}.{key}[{ti}]");
                    let Some(po) = pane.as_object() else {
                        push(
                            out,
                            tp,
                            "EXPECTED_OBJECT",
                            "tab entry must be an object",
                            "Use `{\"id\": \"...\", \"label\": \"...\", \"blocks\": [...]}`.",
                        );
                        continue;
                    };
                    check_opt_text(out, po, &tp, &["id", "title", "label", "subtitle", "badge"]);
                    let has_label = po
                        .get("label")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.trim().is_empty())
                        || po
                            .get("title")
                            .and_then(Value::as_str)
                            .is_some_and(|s| !s.trim().is_empty());
                    if !has_label {
                        push(
                            out,
                            format!("{tp}.label"),
                            "MISSING_REQUIRED_FIELD",
                            "tab requires a non-empty `label` (or `title`)",
                            "Add `\"label\": \"Overview\"` to the tab.",
                        );
                    }
                    match po
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                    {
                        Some(tid) if !tid.contains("{{") => {
                            if !tab_ids.insert(tid) {
                                push(
                                    out,
                                    format!("{tp}.id"),
                                    "DUPLICATE_ID",
                                    format!("duplicate tab id `{tid}`"),
                                    "Use unique `id` values for each tab.",
                                );
                            }
                        }
                        _ => push(
                            out,
                            format!("{tp}.id"),
                            "INVALID_ID",
                            "tab `id` must be a non-empty static string",
                            "Add a unique static `id`, e.g. `\"id\": \"tab-1\"`.",
                        ),
                    }
                    if let Some(inner) = po.get("blocks") {
                        check_blocks_diag(
                            inner,
                            &format!("{tp}.blocks"),
                            template,
                            ids,
                            depth + 1,
                            grid_depth,
                            drill_depth,
                            out,
                        );
                    } else {
                        push(
                            out,
                            format!("{tp}.blocks"),
                            "MISSING_REQUIRED_FIELD",
                            "tab requires a `blocks` array",
                            "Add `\"blocks\": [...]` to the tab.",
                        );
                    }
                }
                if let Some(sel) = obj.get("selected")
                    && !is_placeholder(sel, template)
                    && let Some(s) = sel.as_str()
                    && !s.is_empty()
                    && !tab_ids.contains(s)
                {
                    let mut valid: Vec<&str> = tab_ids.into_iter().collect();
                    valid.sort_unstable();
                    push(
                        out,
                        format!("{bp}.selected"),
                        "UNKNOWN_TAB_ID",
                        format!("`selected` tab `{s}` does not match any tab id"),
                        format!("Set `selected` to one of: {}.", valid.join(", ")),
                    );
                }
            }
            "split" | "columns" => {
                if let Some(panes) = obj.get("items").and_then(Value::as_array) {
                    if panes.is_empty() {
                        push(
                            out,
                            format!("{bp}.items"),
                            "EMPTY_COLLECTION",
                            format!("`{kind}` requires at least one pane"),
                            "Add at least one `{blocks: [...]}` pane.",
                        );
                    }
                    for (pi, pane) in panes.iter().enumerate() {
                        let pp = format!("{bp}.items[{pi}]");
                        if let Some(po) = pane.as_object() {
                            check_opt_text(out, po, &pp, &["id", "title", "subtitle"]);
                            if let Some(inner) = po.get("blocks") {
                                check_blocks_diag(
                                    inner,
                                    &format!("{pp}.blocks"),
                                    template,
                                    ids,
                                    depth + 1,
                                    grid_depth,
                                    drill_depth,
                                    out,
                                );
                            } else {
                                push(
                                    out,
                                    format!("{pp}.blocks"),
                                    "MISSING_REQUIRED_FIELD",
                                    "pane requires `blocks`",
                                    "Add `\"blocks\": [...]` to each pane.",
                                );
                            }
                        } else {
                            push(
                                out,
                                pp,
                                "EXPECTED_OBJECT",
                                "pane must be an object",
                                "Use `{\"blocks\": [...]}`.",
                            );
                        }
                    }
                } else {
                    push(
                        out,
                        format!("{bp}.items"),
                        "MISSING_REQUIRED_FIELD",
                        format!("`{kind}` requires an `items` array"),
                        "Add `\"items\": [{\"blocks\": [...]}]`.",
                    );
                }
            }
            "code" => {
                if !obj.get("code").is_some_and(Value::is_string)
                    && !obj.get("body").is_some_and(Value::is_string)
                {
                    push(
                        out,
                        format!("{bp}.code"),
                        "MISSING_REQUIRED_FIELD",
                        "`code` block requires a `code` (or `body`) string",
                        "Add `\"code\": \"...\"` with the code/log text to display.",
                    );
                }
                if let Some(ml) = obj.get("max_lines")
                    && !is_placeholder(ml, template)
                    && ml.as_u64().is_none_or(|n| n == 0)
                {
                    push(
                        out,
                        format!("{bp}.max_lines"),
                        "INVALID_MAX_LINES",
                        "`code.max_lines` must be a positive integer",
                        "Set `max_lines` to an integer >= 1 (e.g. `20`) or omit it.",
                    );
                }
            }
            "diff" | "markdown" => {
                if !obj.get("body").is_some_and(Value::is_string) {
                    push(
                        out,
                        format!("{bp}.body"),
                        "MISSING_REQUIRED_FIELD",
                        format!("`{kind}` requires a `body` string"),
                        "Add `\"body\": \"...\"`.",
                    );
                }
            }
            "input" => {
                if !obj.get("placeholder").is_some_and(Value::is_string) {
                    push(
                        out,
                        format!("{bp}.placeholder"),
                        "MISSING_REQUIRED_FIELD",
                        "`input` requires a `placeholder` string",
                        "Add `\"placeholder\": \"Type a command...\"`.",
                    );
                }
                if !obj
                    .get("action_id")
                    .is_some_and(|v| is_placeholder(v, template))
                {
                    check_req_text(
                        out,
                        obj,
                        &bp,
                        "action_id",
                        "Add a non-empty `\"action_id\"` to route submitted text.",
                    );
                }
            }
            "chart" | "bars" | "sparkline" => {
                if kind == "chart"
                    && let Some(style) = obj.get("style")
                    && !is_placeholder(style, template)
                    && !matches!(
                        style.as_str(),
                        Some("bar" | "bars" | "horizontal_bars" | "line" | "sparkline")
                    )
                {
                    push(
                        out,
                        format!("{bp}.style"),
                        "UNSUPPORTED_CHART_STYLE",
                        format!("unsupported chart style `{}`", style.as_str().unwrap_or("")),
                        "Use one of: `bars`, `horizontal_bars`, `sparkline`, `line`.",
                    );
                }
                check_items_diag(kind, obj, &bp, template, drill_depth, out);
            }
            "table" => {
                let headers = obj.get("headers");
                let header_len = match headers {
                    Some(h) if is_placeholder(h, template) => None,
                    Some(Value::Array(a)) if !a.is_empty() && a.iter().all(Value::is_string) => {
                        Some(a.len())
                    }
                    _ => {
                        push(
                            out,
                            format!("{bp}.headers"),
                            "MISSING_REQUIRED_FIELD",
                            "`table` requires a non-empty string array `headers`",
                            "Add `\"headers\": [\"Name\", \"Status\"]`.",
                        );
                        None
                    }
                };
                let rows_val = match (obj.get("rows"), obj.get("items")) {
                    (Some(_), Some(_)) => {
                        push(
                            out,
                            &bp,
                            "CONFLICTING_FIELDS",
                            "`table` cannot define both `rows` and `items`",
                            "Keep only `rows`.",
                        );
                        None
                    }
                    (Some(r), None) | (None, Some(r)) => Some(r),
                    (None, None) => {
                        push(
                            out,
                            format!("{bp}.rows"),
                            "MISSING_REQUIRED_FIELD",
                            "`table` requires a `rows` array",
                            "Add `\"rows\": [[\"cell1\", \"cell2\"]]`.",
                        );
                        None
                    }
                };
                if let Some(rv) = rows_val
                    && !is_placeholder(rv, template)
                {
                    if let Some(rows) = rv.as_array() {
                        for (ri, row) in rows.iter().enumerate() {
                            if is_placeholder(row, template) {
                                continue;
                            }
                            if let Some(cells) = row.as_array() {
                                if cells
                                    .iter()
                                    .any(|c| c.is_array() || c.is_object() || c.is_null())
                                {
                                    push(
                                        out,
                                        format!("{bp}.rows[{ri}]"),
                                        "INVALID_TABLE_CELL",
                                        "table cells must be strings, numbers, or booleans",
                                        "Convert nested objects/nulls in table cells to strings.",
                                    );
                                } else if let Some(hlen) = header_len
                                    && cells.len() != hlen
                                {
                                    push(
                                        out,
                                        format!("{bp}.rows[{ri}]"),
                                        "ROW_WIDTH_MISMATCH",
                                        format!(
                                            "row has {} cells, expected {hlen} to match headers",
                                            cells.len()
                                        ),
                                        format!(
                                            "Ensure every row in `rows` has exactly {hlen} cells."
                                        ),
                                    );
                                }
                            } else {
                                push(
                                    out,
                                    format!("{bp}.rows[{ri}]"),
                                    "EXPECTED_ARRAY",
                                    "each table row must be an array of scalars",
                                    "Wrap each row in `[...]` matching `headers` length.",
                                );
                            }
                        }
                    } else {
                        push(
                            out,
                            format!("{bp}.rows"),
                            "EXPECTED_ARRAY",
                            "`table.rows` must be an array of rows",
                            "Provide `\"rows\": [[...]]`.",
                        );
                    }
                }
            }
            "metrics" | "kpi" | "stats" | "progress" | "gauges" | "list" | "rows" | "kv"
            | "key_value" | "timeline" | "pills" | "tags" | "status" | "actions" | "buttons" => {
                if matches!(kind, "metrics" | "kpi" | "stats")
                    && let Some(cols) = obj.get("columns")
                    && !is_placeholder(cols, template)
                    && cols.as_i64().is_none()
                {
                    push(
                        out,
                        format!("{bp}.columns"),
                        "INVALID_COLUMNS",
                        "`columns` must be an integer",
                        "Set `columns` to 1, 2, or 3.",
                    );
                }
                check_items_diag(kind, obj, &bp, template, drill_depth, out);
            }
            "image" => {
                if obj.contains_key("src") && obj.contains_key("url") {
                    push(
                        out,
                        &bp,
                        "CONFLICTING_FIELDS",
                        "`image` cannot define both `src` and `url`",
                        "Keep only `src`.",
                    );
                } else {
                    let src_val = obj.get("src").or_else(|| obj.get("url"));
                    match src_val {
                        Some(v) if is_placeholder(v, template) => {}
                        Some(v) if v.as_str().is_some_and(super::layout::is_safe_media_src) => {}
                        Some(_) => push(
                            out,
                            format!("{bp}.src"),
                            "INVALID_MEDIA_SRC",
                            "`image.src` must be a safe `assets/...` path, `/dashboards/{id}/assets/...` path, or `https://` URL",
                            "Use a relative `assets/...` path or `https://...` URL (never `javascript:`, `file:`, or `..`).",
                        ),
                        None => push(
                            out,
                            format!("{bp}.src"),
                            "MISSING_REQUIRED_FIELD",
                            "`image` requires a non-empty `src` (or `url`) string",
                            "Add `\"src\": \"assets/cover.png\"` or `\"src\": \"https://...\"`.",
                        ),
                    }
                }
                for num_key in ["aspect_ratio", "height"] {
                    if let Some(v) = obj.get(num_key)
                        && !v.is_null()
                        && !is_placeholder(v, template)
                        && !v.as_f64().is_some_and(|n| n.is_finite() && n > 0.0)
                    {
                        push(
                            out,
                            format!("{bp}.{num_key}"),
                            "EXPECTED_POSITIVE_NUMBER",
                            format!("`image.{num_key}` must be a positive number"),
                            format!("Set `{num_key}` to a positive number or omit it."),
                        );
                    }
                }
                if let Some(act) = obj.get("action") {
                    check_action_diag(
                        out,
                        act,
                        &format!("{bp}.action"),
                        template,
                        false,
                        drill_depth,
                    );
                }
            }
            "audio" => {
                if obj.contains_key("src") && obj.contains_key("url") {
                    push(
                        out,
                        &bp,
                        "CONFLICTING_FIELDS",
                        "`audio` cannot define both `src` and `url`",
                        "Keep only `src`.",
                    );
                } else {
                    let src_val = obj.get("src").or_else(|| obj.get("url"));
                    match src_val {
                        Some(v) if is_placeholder(v, template) => {}
                        Some(v) if v.as_str().is_some_and(super::layout::is_safe_media_src) => {}
                        Some(_) => push(
                            out,
                            format!("{bp}.src"),
                            "INVALID_MEDIA_SRC",
                            "`audio.src` must be a safe `assets/...` path, `/dashboards/{id}/assets/...` path, or `https://` URL",
                            "Use a relative `assets/...` path or `https://...` URL (never `javascript:`, `file:`, or `..`).",
                        ),
                        None => push(
                            out,
                            format!("{bp}.src"),
                            "MISSING_REQUIRED_FIELD",
                            "`audio` requires a non-empty `src` (or `url`) string",
                            "Add `\"src\": \"assets/briefing.mp3\"` or `\"src\": \"https://...\"`.",
                        ),
                    }
                }
                if let Some(v) = obj.get("duration_sec")
                    && !v.is_null()
                    && !is_placeholder(v, template)
                    && !v.as_f64().is_some_and(|n| n.is_finite() && n >= 0.0)
                {
                    push(
                        out,
                        format!("{bp}.duration_sec"),
                        "EXPECTED_NON_NEGATIVE_NUMBER",
                        "`audio.duration_sec` must be a non-negative number",
                        "Set `duration_sec` to a number >= 0 (e.g. `125`) or omit it.",
                    );
                }
            }
            "video" => {
                if obj.contains_key("src") && obj.contains_key("url") {
                    push(
                        out,
                        &bp,
                        "CONFLICTING_FIELDS",
                        "`video` cannot define both `src` and `url`",
                        "Keep only `src`.",
                    );
                } else {
                    let src_val = obj.get("src").or_else(|| obj.get("url"));
                    match src_val {
                        Some(v) if is_placeholder(v, template) => {}
                        Some(v) if v.as_str().is_some_and(super::layout::is_safe_media_src) => {}
                        Some(_) => push(
                            out,
                            format!("{bp}.src"),
                            "INVALID_MEDIA_SRC",
                            "`video.src` must be a safe `assets/...` path, `/dashboards/{id}/assets/...` path, or `https://` URL",
                            "Use a relative `assets/...` path or `https://...` URL (never `javascript:`, `file:`, or `..`).",
                        ),
                        None => push(
                            out,
                            format!("{bp}.src"),
                            "MISSING_REQUIRED_FIELD",
                            "`video` requires a non-empty `src` (or `url`) string",
                            "Add `\"src\": \"assets/clip.mp4\"` or `\"src\": \"https://...\"`.",
                        ),
                    }
                }
                if let Some(poster) = obj.get("poster")
                    && !poster.is_null()
                    && !is_placeholder(poster, template)
                    && let Some(p) = poster.as_str()
                    && !p.trim().is_empty()
                    && !super::layout::is_safe_media_src(p)
                {
                    push(
                        out,
                        format!("{bp}.poster"),
                        "INVALID_MEDIA_SRC",
                        "`video.poster` must be a safe `assets/...` path, `/dashboards/{id}/assets/...` path, or `https://` URL",
                        "Use a relative `assets/...` image path or `https://...` URL.",
                    );
                }
                if let Some(v) = obj.get("aspect_ratio")
                    && !v.is_null()
                    && !is_placeholder(v, template)
                    && !v.as_f64().is_some_and(|n| n.is_finite() && n > 0.0)
                {
                    push(
                        out,
                        format!("{bp}.aspect_ratio"),
                        "EXPECTED_POSITIVE_NUMBER",
                        "`video.aspect_ratio` must be a positive number",
                        "Set `aspect_ratio` to a positive number (e.g. `1.777`) or omit it.",
                    );
                }
            }
            "card" | "header" | "divider" | "filter_bar" => {}
            other => push(
                out,
                format!("{bp}.type"),
                "UNKNOWN_BLOCK_TYPE",
                format!("unknown native UI block type `{other}`"),
                "Use a supported block: `hero`, `grid`, `disclosure`, `tabs`, `timeline`, `code`, `kv`, `input`, `image`, `audio`, `video`, `metrics`, `progress`, `chart`, `list`, `pills`, `actions`, `table`, `card`, `divider`.",
            ),
        }
    }
}

fn check_items_diag(
    kind: &str,
    obj: &Map<String, Value>,
    bp: &str,
    template: bool,
    drill_depth: usize,
    out: &mut Vec<Diagnostic>,
) {
    let items_val = if matches!(kind, "list" | "rows" | "timeline") {
        match (obj.get("items"), obj.get("rows")) {
            (Some(_), Some(_)) => {
                push(
                    out,
                    bp,
                    "CONFLICTING_FIELDS",
                    format!("`{kind}` cannot define both `items` and `rows`"),
                    "Keep only `items`.",
                );
                return;
            }
            (Some(v), None) | (None, Some(v)) => v,
            (None, None) => {
                push(
                    out,
                    format!("{bp}.items"),
                    "MISSING_REQUIRED_FIELD",
                    format!("`{kind}` requires an `items` array"),
                    "Add `\"items\": [...]`.",
                );
                return;
            }
        }
    } else if let Some(v) = obj.get("items") {
        v
    } else {
        push(
            out,
            format!("{bp}.items"),
            "MISSING_REQUIRED_FIELD",
            format!("`{kind}` requires an `items` array"),
            "Add `\"items\": [...]`.",
        );
        return;
    };
    if is_placeholder(items_val, template) {
        return;
    }
    let Some(arr) = items_val.as_array() else {
        push(
            out,
            format!("{bp}.items"),
            "EXPECTED_ARRAY",
            "`items` must be an array",
            "Provide a JSON array of item objects.",
        );
        return;
    };
    for (idx, item) in arr.iter().enumerate() {
        let ip = format!("{bp}.items[{idx}]");
        let Some(io) = item.as_object() else {
            push(
                out,
                ip,
                "EXPECTED_OBJECT",
                "item must be a JSON object",
                "Each entry in `items` must be an object.",
            );
            continue;
        };
        check_opt_text(
            out,
            io,
            &ip,
            &[
                "title", "subtitle", "label", "key", "time", "tone", "delta", "icon", "detail",
                "badge", "style",
            ],
        );
        if let Some(copyable) = io.get("copyable")
            && !copyable.is_boolean()
            && !is_placeholder(copyable, template)
        {
            push(
                out,
                format!("{ip}.copyable"),
                "EXPECTED_BOOLEAN",
                "`copyable` must be a boolean",
                "Set `\"copyable\": true` or `false`.",
            );
        }
        match kind {
            "list" | "rows" | "timeline" => {
                check_req_text(
                    out,
                    io,
                    &ip,
                    "title",
                    "Add a non-empty `title` string to each item.",
                );
            }
            "kv" | "key_value" => {
                let has_key = ["key", "label", "title"].iter().any(|k| {
                    io.get(*k)
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.trim().is_empty())
                });
                if !has_key {
                    push(
                        out,
                        format!("{ip}.key"),
                        "MISSING_REQUIRED_FIELD",
                        "`kv` item requires a non-empty `key` (or `label`)",
                        "Add `\"key\": \"Region\"` to each `kv` item.",
                    );
                }
            }
            _ => check_req_text(
                out,
                io,
                &ip,
                "label",
                "Add a non-empty `label` string to each item.",
            ),
        }
        if matches!(kind, "metrics" | "kpi" | "stats" | "kv" | "key_value")
            && !matches!(
                io.get("value"),
                Some(Value::Number(_) | Value::String(_) | Value::Bool(_))
            )
        {
            push(
                out,
                format!("{ip}.value"),
                "MISSING_REQUIRED_FIELD",
                format!("`{kind}` item requires a scalar `value`"),
                "Set `value` to a string, number, or boolean.",
            );
        }
        if matches!(kind, "chart" | "bars" | "sparkline" | "progress" | "gauges")
            && !io
                .get("value")
                .is_some_and(|v| v.is_number() || is_placeholder(v, template))
        {
            push(
                out,
                format!("{ip}.value"),
                "EXPECTED_NUMBER",
                format!("`{kind}` item requires a numeric `value`"),
                "Provide a JSON number for `value` (e.g. `42`).",
            );
        }
        if let Some(max) = io.get("max")
            && !max.is_number()
            && !is_placeholder(max, template)
        {
            push(
                out,
                format!("{ip}.max"),
                "EXPECTED_NUMBER",
                "`max` must be a number",
                "Set `max` to a positive number (e.g. `100`).",
            );
        }
        if let Some(act) = io.get("action") {
            if matches!(kind, "kv" | "key_value") {
                push(
                    out,
                    format!("{ip}.action"),
                    "DISALLOWED_FIELD",
                    "`kv` rows are read-only and cannot carry `action`",
                    "Use a `list` block for actionable rows, or `copyable: true` for copyable values.",
                );
            } else {
                check_action_diag(
                    out,
                    act,
                    &format!("{ip}.action"),
                    template,
                    false,
                    drill_depth,
                );
            }
        } else if matches!(kind, "actions" | "buttons") {
            push(
                out,
                format!("{ip}.action"),
                "MISSING_REQUIRED_FIELD",
                "action button requires an `action` object",
                "Add `\"action\": {\"type\": \"refresh\"}` or `{\"type\": \"action\", \"id\": \"...\"}`.",
            );
        }
    }
}

/// Compile-check a raw native UI definition or bare layout spec, returning
/// either the normalized [`Definition`] or a list of structured [`Diagnostic`]s.
pub fn compile_check(raw: &Value) -> Result<Definition, Vec<Diagnostic>> {
    let mut out = Vec::new();
    let Some(obj) = raw.as_object() else {
        push(
            &mut out,
            "$",
            "EXPECTED_OBJECT",
            "root value must be a JSON object",
            "Provide a JSON object containing `spec` or `blocks`.",
        );
        return Err(out);
    };
    let mut wrapped = obj.clone();
    if !wrapped.contains_key("spec")
        && !(wrapped.get("desktop_only") == Some(&Value::Bool(true))
            && (wrapped.contains_key("desktop_layout") || wrapped.contains_key("desktop")))
    {
        let mut bare_spec = Map::new();
        for k in ["header", "blocks", "sections"] {
            if let Some(v) = wrapped.remove(k) {
                bare_spec.insert(k.to_owned(), v);
            }
        }
        if !bare_spec.is_empty() {
            wrapped.insert("spec".to_owned(), Value::Object(bare_spec));
        }
    }
    if let Some(schema) = wrapped.get("schema").and_then(Value::as_str)
        && !is_supported_schema(schema)
    {
        push(
            &mut out,
            "$.schema",
            "UNSUPPORTED_SCHEMA",
            format!("unsupported schema `{schema}`"),
            "Use `\"pod_ui_v2\"` or `\"pod_ui_v1\"` (or omit `schema`).",
        );
    }
    if let Some(tid) = wrapped.get("type_id").and_then(Value::as_str)
        && !tid.is_empty()
        && (!is_valid_slug(tid)
            || RESERVED_BUILTIN_TYPE_IDS.contains(&tid)
            || matches!(tid, "countdown" | "story" | "audio" | "video" | "question"))
    {
        push(
            &mut out,
            "$.type_id",
            "INVALID_TYPE_ID",
            format!("invalid or reserved type_id `{tid}`"),
            "Use 2-64 lowercase ASCII letters, digits, hyphens, or underscores starting with a letter.",
        );
    }
    if let Some(params) = wrapped.get("parameters").and_then(Value::as_object) {
        for (k, v) in params {
            if !is_valid_field_key(k) {
                push(
                    &mut out,
                    format!("$.parameters.{k}"),
                    "INVALID_PARAMETER_KEY",
                    format!("invalid parameter key `{k}`"),
                    "Use lowercase snake_case keys like `ready_count`.",
                );
            }
            if !matches!(
                v.as_str(),
                Some("string" | "number" | "boolean" | "array" | "object")
            ) {
                push(
                    &mut out,
                    format!("$.parameters.{k}"),
                    "INVALID_PARAMETER_TYPE",
                    "unsupported parameter type",
                    "Use one of: `string`, `number`, `boolean`, `array`, `object`.",
                );
            }
        }
    }
    if let Some(iv) = wrapped.get("refresh_interval_sec").and_then(Value::as_u64)
        && (1..=4).contains(&iv)
    {
        push(
            &mut out,
            "$.refresh_interval_sec",
            "INVALID_REFRESH_INTERVAL",
            "`refresh_interval_sec` must be 0 or at least 5",
            "Set `refresh_interval_sec` to `0` (manual) or `5`+.",
        );
    }
    if serde_json::to_vec(raw).map(|v| v.len()).unwrap_or(0) > MAX_SPEC_BYTES {
        push(
            &mut out,
            "$",
            "SPEC_TOO_LARGE",
            "definition exceeds 128 KiB limit",
            "Move large readings into `data` or trim static content.",
        );
    }
    if let Some(spec) = wrapped.get("spec") {
        validate_layout(spec, "$.spec", true, 0, &mut out);
        check_tokens(spec, "$.spec", &mut out);
    } else if !(wrapped.get("desktop_only") == Some(&Value::Bool(true))
        && (wrapped.contains_key("desktop_layout") || wrapped.contains_key("desktop")))
    {
        push(
            &mut out,
            "$.spec",
            "MISSING_REQUIRED_FIELD",
            "missing `spec` (or top-level `blocks`/`sections`/`header`)",
            "Add `\"blocks\": [...]` or `\"spec\": {\"blocks\": [...]}`.",
        );
    }
    if let Some(dl) = wrapped
        .get("desktop_layout")
        .or_else(|| wrapped.get("desktop"))
    {
        validate_layout(dl, "$.desktop_layout", true, 0, &mut out);
        check_tokens(dl, "$.desktop_layout", &mut out);
    }
    if !out.is_empty() {
        return Err(out);
    }
    Definition::parse(Value::Object(wrapped)).map_err(|msg| {
        vec![Diagnostic::new(
            "$",
            "PARSE_ERROR",
            msg,
            "Check top-level keys against the pod_ui_v2 definition schema.",
        )]
    })
}
