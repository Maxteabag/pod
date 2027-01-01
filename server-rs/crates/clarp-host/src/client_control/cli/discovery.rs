use super::*;
use clarp_kernel::artifacts::Artifact;
use std::fmt::Write;

pub(super) fn find(
    app: &App,
    reader: &Reader,
    args: &mut Args<'_>,
    rest: &[&str],
) -> Result<Value> {
    let query = match rest {
        [] => String::new(),
        [query] => query.trim().to_lowercase(),
        _ => return Err(bad(USAGE)),
    };
    let session = args.flags.remove("session").map(str::trim);
    let limit = args.number("limit", 20usize)?;
    if session == Some("") || limit == 0 {
        return Err(bad("expected a nonempty session and positive limit"));
    }
    args.done()?;
    let rows = crate::library::search_readable(
        app,
        reader,
        session.unwrap_or_default(),
        limit,
        |a| matches_audio(a, &query),
        project,
    );
    Ok(json!({"artifacts": rows}))
}

fn podcast(a: &Artifact) -> bool {
    a.payload.get("podcast").is_some_and(|v| !v.is_null())
}

fn matches_audio(a: &Artifact, query: &str) -> bool {
    if a.kind != "audio" && !podcast(a) {
        return false;
    }
    let contains = |s: &str| s.to_lowercase().contains(query);
    let payload = a.public_payload();
    query.is_empty()
        || [&a.title, &a.summary, &a.session, &a.artifact_id]
            .iter()
            .any(|s| contains(s))
        || ["chapters", clarp_artifacts::model::AUDIO_SECTIONS]
            .iter()
            .filter_map(|key| payload.get(*key)?.as_array())
            .flatten()
            .any(|c| c["title"].as_str().is_some_and(contains))
}

fn project(a: &Artifact) -> Value {
    let payload = a.public_payload();
    let chapters: Vec<_> = payload
        .get("chapters")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .enumerate()
        .map(|(index, c)| {
            let mut chapter = json!({
                "chapter_index": index, "title": c["title"],
                "start_sec": c["start_ms"].as_f64().map(|ms| ms / 1000.0)
            });
            if let Some(level) = c.get("level") {
                chapter["level"] = level.clone();
            }
            chapter
        })
        .collect();
    let kind = if podcast(a) {
        "podcast"
    } else if chapters.is_empty() {
        "audio"
    } else {
        "audiobook"
    };
    let duration = payload.get("duration_ms").and_then(Value::as_u64);
    json!({"artifact_id":a.artifact_id, "session":a.session, "title":a.title,
        "kind":kind, "created_at":a.created_at, "duration_ms":duration,
        "duration_sec":duration.map(|ms| ms as f64 / 1000.0), "chapters":chapters})
}

pub(super) fn display(value: &Value) -> String {
    let mut out = String::new();
    for row in value["artifacts"].as_array().into_iter().flatten() {
        if let Some(framed) = row["framed"].as_str() {
            let id = row["artifact_id"].as_str().unwrap_or_default();
            let _ = writeln!(out, "{id}  came by a link\n{framed}");
            continue;
        }
        let duration = row["duration_sec"]
            .as_f64()
            .map_or_else(|| "unknown duration".into(), |s| format!("{s}s"));
        let _ = writeln!(
            out,
            "{}  {}  {}  {}  {}  created {}",
            row["artifact_id"].as_str().unwrap_or_default(),
            row["title"],
            row["session"].as_str().unwrap_or_default(),
            row["kind"].as_str().unwrap_or_default(),
            duration,
            row["created_at"]
        );
        for c in row["chapters"].as_array().into_iter().flatten() {
            let _ = writeln!(
                out,
                "  --chapter {}  {}  {}s",
                c["chapter_index"], c["title"], c["start_sec"]
            );
        }
    }
    if out.is_empty() {
        "No matching audio artifacts.".into()
    } else {
        out
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn search_uses_only_public_chapters_and_preserves_track_offsets() {
        let mut a: Artifact = serde_json::from_value(json!({
            "artifact_id":"A-123", "agent_id":"a", "session":"Narrator", "type":"audio",
            "title":"Book", "summary":"Vocal training", "status":"ready", "reference_id":"",
            "created_at":1,"updated_at":2,
            "payload":{"duration_ms":4100,"chapters":[{"title":"First","start_ms":0},{"title":"Épilogue","start_ms":125}]}
        })).unwrap();
        assert!(!matches_audio(&a, "épilogue"));
        assert_eq!(project(&a)["kind"], "audio");
        a.audio_chapters_validated = true;
        for query in ["a-123", "narrator", "book", "vocal", "épilogue"] {
            assert!(matches_audio(&a, query));
        }
        let row = project(&a);
        assert_eq!(row["kind"], "audiobook");
        assert_eq!(row["duration_sec"], 4.1);
        assert_eq!(
            row["chapters"][1],
            json!({"chapter_index":1,"title":"Épilogue","start_sec":0.125})
        );
        assert!(display(&json!({"artifacts":[row]})).contains("--chapter 1"));
        a.kind = "document".into();
        assert!(!matches_audio(&a, ""));
        a.payload.insert("podcast".into(), json!({}));
        assert!(matches_audio(&a, ""));
        assert_eq!(project(&a)["kind"], "podcast");
    }
}
