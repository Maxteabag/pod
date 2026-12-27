//! `chapters ARTIFACT_ID CHAPTERS_FILE`: the chapters of an audio artifact, from a file. A long
//! audiobook's do not fit in an argument.

use super::*;

pub(super) async fn run(app: &App, call: &ToolCall, args: &[String]) -> Result<Value, String> {
    let parsed = parse(args, &[], &[], &["artifact_id", "chapters_file"])?;
    let id = &parsed.positional[0];
    let text = text_of(call, &parsed.positional[1], "the list of chapters")?;
    let given: Value = serde_json::from_str(&text)
        .map_err(|error| format!("the list of chapters is not JSON: {error}"))?;
    // The list alone, or an object with it, as an artifact's payload shows it.
    let patch = match given {
        Value::Object(fields) => {
            let kept: Map<String, Value> = fields
                .into_iter()
                .filter(|(key, _)| {
                    ["chapters", clarp_artifacts::model::AUDIO_SECTIONS].contains(&key.as_str())
                })
                .collect();
            if !kept.contains_key("chapters") {
                return Err("the file has no \"chapters\"".to_owned());
            }
            Value::Object(kept)
        }
        list => json!({ "chapters": list }),
    };
    let audio = library::find(app, id).is_some_and(|artifact| artifact["type"] == "audio");
    if !audio {
        return Err(format!("no audio artifact '{id}'"));
    }
    let body = Map::from_iter([("payload_patch".to_owned(), patch)]);
    library::change(app, id, body)
        .await
        .map(|done| done["artifact"].clone())
        .map_err(|error| refusal(&error))
}
