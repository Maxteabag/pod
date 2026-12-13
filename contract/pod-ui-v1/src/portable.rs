//! Extra checks for data crossing an organization boundary. A local
//! dashboard may carry application-specific metadata. A shared template
//! carries only display fields and action descriptors.
use super::{Definition, SCHEMA, bind};
use serde_json::Value;

type Check = Result<(), String>;

impl Definition {
    /// Validate before sending as well as on receipt. An Org never supplies
    /// a local program and cannot hide one under an unrecognized field.
    pub fn from_catalog(id: &str, value: &Value) -> Result<Self, String> {
        if id.is_empty()
            || value["type_id"] != id
            || value["schema"] != SCHEMA
            || value.get("command").is_some()
            || value.get("action_command").is_some()
        {
            return Err("expected a matching named portable pod_ui_v1 template".into());
        }
        let def = Self::parse(value.clone())?;
        for name in def.parameters.keys() {
            if !public_name(name) {
                return Err("reserved parameter name".into());
            }
        }
        for view in std::iter::once(&def.spec).chain(&def.desktop_layout) {
            fields(view, &[], &["header", "blocks", "sections"])?;
            if let Some(header) = view.get("header")
                && !binding(header)
            {
                fields(header, &["title", "subtitle", "badge", "badge_tone"], &[])?;
            }
            if let Some(nodes) = view.get("blocks") {
                blocks(nodes)?;
            }
            if let Some(sections) = view.get("sections") {
                groups(sections)?;
            }
        }
        Ok(def)
    }
}

fn binding(value: &Value) -> bool {
    value.as_str().and_then(bind::exact).is_some()
}

fn public_name(name: &str) -> bool {
    !matches!(
        name.to_ascii_lowercase().as_str(),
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

fn scalar(value: &Value) -> bool {
    value.is_string() || value.is_number() || value.is_boolean()
}

fn fields(row: &Value, simple: &[&str], nested: &[&str]) -> Check {
    for (k, v) in row.as_object().ok_or("expected portable object")? {
        if !(nested.contains(&k.as_str()) || simple.contains(&k.as_str()) && scalar(v)) {
            return Err("unknown or non-display field in shared template".into());
        }
    }
    Ok(())
}

fn groups(nodes: &Value) -> Check {
    for group in nodes.as_array().ok_or("expected groups")? {
        fields(group, &["id", "title", "subtitle"], &["blocks"])?;
        blocks(&group["blocks"])?;
    }
    Ok(())
}

fn blocks(nodes: &Value) -> Check {
    const DISPLAY: &[&str] = &[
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
    ];
    for block in nodes.as_array().ok_or("expected blocks")? {
        let kind = block["type"].as_str().unwrap_or("card");
        match kind {
            "tabs" | "split" | "columns" => {
                fields(block, DISPLAY, &["items"])?;
                groups(&block["items"])?;
            }
            "collapsible" => {
                fields(block, DISPLAY, &["blocks"])?;
                blocks(&block["blocks"])?;
            }
            "table" => fields(block, DISPLAY, &["headers", "rows"])?,
            "metrics" | "kpi" | "stats" | "progress" | "gauges" | "chart" | "bars"
            | "sparkline" | "list" | "rows" | "kv" | "key_value" | "timeline" | "pills"
            | "tags" | "status" | "actions" | "buttons" => {
                fields(block, DISPLAY, &["items"])?;
                if !binding(&block["items"]) {
                    for item in block["items"].as_array().ok_or("expected items")? {
                        fields(
                            item,
                            &[
                                "id", "label", "title", "subtitle", "value", "max", "detail",
                                "delta", "tone", "icon", "badge", "style",
                            ],
                            &["action"],
                        )?;
                        if let Some(action) = item.get("action") {
                            fields(
                                action,
                                &["type", "id", "session", "text", "url"],
                                &["payload"],
                            )?;
                            if let Some(args) = action["payload"].as_object()
                                && args.keys().any(|k| !public_name(k))
                            {
                                return Err("reserved action argument".into());
                            }
                        }
                    }
                }
            }
            _ => fields(block, DISPLAY, &[])?,
        }
    }
    Ok(())
}
