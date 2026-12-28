use serde_json::{Value, json};

/// Extend the historical snapshots with the one new trigger advertised by contract 321.
pub fn with_capture_trigger(mut value: Value) -> Value {
    fn extend(row: &mut Value) {
        match row {
            Value::Object(fields) => {
                if fields
                    .get("template_id")
                    .is_some_and(|id| id == "scheduled-prompt")
                    && let Some(Value::Array(ids)) = fields.get_mut("supported_trigger_ids")
                {
                    ids.push(json!("capture-ready"));
                }
                fields.values_mut().for_each(extend);
            }
            Value::Array(rows) => rows.iter_mut().for_each(extend),
            _ => {}
        }
    }
    extend(&mut value);
    value
}
