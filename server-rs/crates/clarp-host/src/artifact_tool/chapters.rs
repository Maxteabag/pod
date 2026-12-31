//! `chapters ARTIFACT_ID CHAPTERS_FILE`: the chapters of an audio artifact, from a file. A long
//! audiobook's do not fit in an argument.

use super::*;

/// The chapters a file gives: the list alone, or an object with it (and its headings), as an
/// artifact's payload shows them.
pub(super) fn given(call: &ToolCall, file: &str) -> Result<Map<String, Value>, String> {
    let text = text_of(call, file, "the list of chapters")?;
    let given: Value = serde_json::from_str(&text)
        .map_err(|error| format!("the list of chapters is not JSON: {error}"))?;
    let Value::Object(mut fields) = given else {
        return Ok(Map::from_iter([("chapters".to_owned(), given)]));
    };
    fields.retain(|key, _| {
        ["chapters", clarp_artifacts::model::AUDIO_SECTIONS].contains(&key.as_str())
    });
    if !fields.contains_key("chapters") {
        return Err("the file has no \"chapters\"".to_owned());
    }
    Ok(fields)
}

pub(super) async fn run(
    app: &App,
    call: &ToolCall,
    args: &[String],
    owner: bool,
) -> Result<Value, String> {
    let parsed = parse(args, &[], &[], &["artifact_id", "chapters_file"])?;
    let id = &parsed.positional[0];
    let patch = Value::Object(given(call, &parsed.positional[1])?);
    let audio = library::find(app, id).is_some_and(|artifact| artifact["type"] == "audio");
    if !audio {
        return Err(format!("no audio artifact '{id}'"));
    }
    let body = Map::from_iter([("payload_patch".to_owned(), patch)]);
    library::change(app, id, body, library::Writer::tool(call, owner))
        .await
        .map(|done| done["artifact"].clone())
        .map_err(|error| refusal(&error))
}
