//! Flat feeds need a bounded, non-interactive sample. A canvas always fetches
//! the actual revision on opening, even when the chat has a preview.
use super::{Fields, SCHEMA};
use serde_json::{Value, json};

fn short(v: &Value) -> Option<Value> {
    match v {
        Value::String(s) => Some(Value::String(s.chars().take(160).collect())),
        Value::Number(_) | Value::Bool(_) => Some(v.clone()),
        _ => None,
    }
}

fn selected(v: &Value, keys: &[&str]) -> Value {
    Value::Object(
        keys.iter()
            .filter_map(|&key| Some((key.to_owned(), short(v.get(key)?)?)))
            .collect(),
    )
}

fn sample(layout: &Value) -> Option<Value> {
    let sections = layout
        .get("sections")
        .and_then(Value::as_array)
        .into_iter()
        .flatten();
    for group in std::iter::once(layout).chain(sections) {
        for block in group
            .get("blocks")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let ty = block["type"].as_str().unwrap_or("card");
            match ty {
                "tabs" | "split" | "columns" => {
                    let panes = block.get("tabs").unwrap_or(&block["items"]).as_array()?;
                    for pane in panes {
                        if let Some(first) = sample(pane) {
                            return Some(first);
                        }
                        if ty == "tabs" {
                            break;
                        }
                    }
                }
                "grid" => {
                    if let Some(first) = sample(block) {
                        return Some(first);
                    }
                }
                "collapsible" | "disclosure" if block["expanded"] == true => {
                    if let Some(first) = sample(block) {
                        return Some(first);
                    }
                }
                "hero" => {
                    return Some(selected(
                        block,
                        &["type", "eyebrow", "title", "subtitle", "badge", "tone"],
                    ));
                }
                "metrics" | "kpi" | "stats" | "progress" | "gauges" | "list" | "rows"
                | "timeline" | "pills" | "tags" | "status" | "kv" | "key_value" => {
                    let items: Vec<_> = block["items"]
                        .as_array()?
                        .iter()
                        .take(3)
                        .map(|v| {
                            selected(
                                v,
                                &[
                                    "title", "label", "key", "time", "value", "delta", "tone",
                                    "max", "detail",
                                ],
                            )
                        })
                        .collect();
                    return Some(json!({"type":ty,"items":items}));
                }
                "chart" | "bars" | "sparkline" => {
                    let point = block["items"].as_array()?.last()?;
                    return Some(
                        json!({"type":"chart","items":[selected(point,&["label","value","tone"])]}),
                    );
                }
                "table" => {
                    let first = block["rows"].as_array()?.first()?;
                    let values = block["headers"]
                        .as_array()?
                        .iter()
                        .zip(first.as_array()?)
                        .take(3)
                        .map(|(h, v)| json!({"label":short(h),"value":short(v)}))
                        .collect::<Vec<_>>();
                    return Some(json!({"type":"metrics","items":values}));
                }
                "card" | "code" | "diff" | "markdown" => {
                    return Some(selected(
                        block,
                        &["type", "title", "body", "code", "text", "language"],
                    ));
                }
                "image" | "audio" | "video" => {
                    return Some(selected(
                        block,
                        &[
                            "type",
                            "title",
                            "subtitle",
                            "caption",
                            "alt",
                            "duration_sec",
                        ],
                    ));
                }
                _ => {}
            }
        }
    }
    None
}

pub fn preview(payload: &Fields) -> Fields {
    let mut fields = Fields::new();
    let schema = payload
        .get("schema")
        .and_then(Value::as_str)
        .unwrap_or(SCHEMA);
    fields.insert("schema".into(), json!(schema));
    fields.insert("preview_only".into(), Value::Bool(true));
    for k in ["revision", "desktop_only", "type_id"] {
        if let Some(v) = payload.get(k) {
            fields.insert(k.to_owned(), v.clone());
        }
    }
    if let Some(spec) = payload.get("spec") {
        let mut compact = json!({"blocks":sample(spec).into_iter().collect::<Vec<_>>()});
        if let Some(header) = spec.get("header") {
            compact["header"] = selected(
                header,
                &["title", "subtitle", "badge", "badge_tone", "badge_count"],
            );
        }
        fields.insert("spec".into(), compact);
    }
    fields
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    #[test]
    fn preview_sends_only_a_sample_of_flat_readings() {
        let full = json!({"schema":SCHEMA,"revision":17,"desktop_only":false,"data":{"private":"secret"},
            "definition":{"command":"unshared program"},
            "spec":{"blocks":[{"type":"tabs","items":[{"blocks":[{"type":"table",
                "headers":["Item","Count"],"rows":[["Jobs",5],["Secret",8]]}]}]}]}});
        let view = Value::Object(preview(full.as_object().unwrap()));
        assert_eq!(view["spec"]["blocks"][0]["items"][1]["value"], 5);
        assert!(view["preview_only"] == true && view["revision"] == 17);
        assert!(!view.to_string().contains("Secret"));
        assert!(view.get("definition").is_none() && view.get("data").is_none());
    }
}
