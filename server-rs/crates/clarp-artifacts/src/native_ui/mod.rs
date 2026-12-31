//! Host projections and agent-owned instance revisions for the shared native layout.
mod preview;
pub use pod_ui_v1::*;
pub use preview::preview;
use serde_json::Value;

pub fn definition(payload: &Fields) -> Result<Definition, String> {
    Definition::parse(
        payload
            .get("definition")
            .cloned()
            .ok_or("missing native UI definition")?,
    )
}

/// Rebuild the public snapshot from the template on import. Nothing received from a
/// different Host may install a local generator or an action program.
pub fn imported(payload: &Fields) -> Result<Fields, String> {
    let def = definition(payload)?.portable();
    let revision = payload
        .get("revision")
        .and_then(Value::as_u64)
        .ok_or("missing revision")?;
    let data = payload
        .get("data")
        .and_then(Value::as_object)
        .ok_or("missing data")?;
    def.instance_from(data.clone(), revision, "import")
}

pub fn redact(payload: &mut Value) {
    if let Some(def) = payload.get_mut("definition").and_then(Value::as_object_mut) {
        def.remove("command");
        def.remove("action_command");
    }
}

/// Called on the owning actor, after any earlier writes. A stale generator cannot
/// overwrite a newer reading, even when the two requests started in the same millisecond.
pub fn updated(current: &Fields, change: &Value) -> Result<Fields, String> {
    let revision = current
        .get("revision")
        .and_then(Value::as_u64)
        .ok_or("missing revision")?;
    if change
        .get("expected_revision")
        .is_some_and(|v| v.as_u64() != Some(revision))
    {
        return Err("native UI revision conflict".into());
    }
    let keys = change.as_object().ok_or("expected native UI update")?;
    if keys.is_empty()
        || keys.keys().any(|k| {
            !matches!(
                k.as_str(),
                "data"
                    | "data_patch"
                    | "spec"
                    | "desktop_layout"
                    | "desktop_only"
                    | "expected_revision"
                    | "title"
                    | "summary"
                    | "version_label"
                    | "status"
            )
        })
        || keys.len() == usize::from(keys.contains_key("expected_revision"))
    {
        return Err("expected data, data_patch, layout or artifact metadata".into());
    }
    let mut def = definition(current)?;
    if ["spec", "desktop_layout", "desktop_only"]
        .iter()
        .any(|k| keys.contains_key(*k))
    {
        if !def.type_id.is_empty() {
            return Err("typed instances accept data updates only".into());
        }
        if let Some(spec) = change.get("spec") {
            def.spec = spec.clone();
        }
        if let Some(layout) = change.get("desktop_layout") {
            def.desktop_layout = (!layout.is_null()).then(|| layout.clone());
        }
        if let Some(only) = change.get("desktop_only") {
            def.desktop_only = only.as_bool().ok_or("desktop_only must be a boolean")?;
        }
        def = Definition::parse(serde_json::json!(def))?;
    }
    let mut data = current
        .get("data")
        .and_then(Value::as_object)
        .cloned()
        .ok_or("missing data")?;
    match (change.get("data"), change.get("data_patch")) {
        (Some(Value::Object(v)), None) => data = v.clone(),
        (None, Some(Value::Object(v))) => data.extend(v.clone()),
        (None, None) => {}
        _ => return Err("supply one object as data or data_patch".into()),
    }
    let source = current
        .get("source")
        .and_then(Value::as_str)
        .unwrap_or("local");
    def.instance_from(
        data,
        revision.checked_add(1).ok_or("revision overflow")?,
        source,
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;
