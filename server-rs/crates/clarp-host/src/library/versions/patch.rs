//! `PATCH /artifacts/<id>`: a part of what an artifact says is changed in place, by the user or by
//! an agent that may. Of a recording that is its chapters, how they are grouped, and the recording
//! itself. A native layout has a `PATCH` of its own ([`super::super::native_ui`]).

use clarp_kernel::artifacts::TRANSCRIPT;

use super::*;

const FIELDS: [&str; 6] = [
    "title",
    "summary",
    "version_label",
    "payload",
    "payload_patch",
    "expected_revision",
];
/// What a recording says of its file: it changes with the file, and not by itself.
const OF_ITS_FILE: [&str; 4] = ["mime_type", "file_name", "size_bytes", "asset_id"];
const RECORDING: [&str; 11] = [
    "url",
    "mime_type",
    "file_name",
    "size_bytes",
    "asset_id",
    "duration_ms",
    "chapters",
    clarp_artifacts::model::AUDIO_SECTIONS,
    "author",
    "thumbnail_url",
    TRANSCRIPT,
];

fn bad(message: impl Into<String>) -> ApiError {
    super::super::refused(StatusCode::BAD_REQUEST, message)
}

/// The change that is asked for, as a patch of an artifact of this kind, and the revision its
/// caller read.
fn asked(kind: &str, body: &[u8]) -> Result<(Map<String, Value>, Option<u64>), ApiError> {
    let mut fields = object(body)?;
    if let Some(other) = fields.keys().find(|key| !FIELDS.contains(&key.as_str())) {
        return Err(bad(format!(
            "{other} cannot be changed here: send {}",
            FIELDS.join(", ")
        )));
    }
    let read = expected(&fields, "expected_revision")?;
    fields.remove("expected_revision");
    if let Some(part) = fields.remove("payload")
        && fields.insert("payload_patch".into(), part).is_some()
    {
        return Err(bad("provide payload or payload_patch, not both"));
    }
    let Some(patch) = fields.get("payload_patch") else {
        return Ok((fields, read));
    };
    let patch = patch
        .as_object()
        .ok_or_else(|| bad("payload must be an object"))?;
    if kind == spec::KIND {
        return Err(bad(
            "the payload of a form is published as a whole: send it with POST",
        ));
    }
    let alone = |key: &&String| {
        kind == "audio" && !patch.contains_key("url") && OF_ITS_FILE.contains(&key.as_str())
    };
    if let Some(alone) = patch.keys().find(alone) {
        return Err(bad(format!(
            "payload {alone} of a published recording changes with its file: send the url of that"
        )));
    }
    let other = |key: &&String| kind == "audio" && !RECORDING.contains(&key.as_str());
    if let Some(other) = patch.keys().find(other) {
        return Err(bad(format!(
            "payload {other} of a published recording cannot be changed here: send {}",
            RECORDING.join(", ")
        )));
    }
    Ok((fields, read))
}

/// The answer of the change; `None` where `id` is no artifact that is changed here.
pub(in crate::library) async fn edited(
    app: &App,
    id: &str,
    body: &[u8],
    principal: &Principal,
    headers: &HeaderMap,
    validate_only: bool,
) -> Result<Option<Value>, ApiError> {
    let reader = crate::bound_privacy::reader_of(app, Some(principal), headers).await?;
    let Some(member) = makers::readable(app, &reader, id).await? else {
        return Ok(None);
    };
    let view = member.agent.view();
    let kind = view.books.artifacts.get(id).map(|found| found.kind.clone());
    let changed_here =
        |kind: &String| history::keeps_history(kind) && *kind != clarp_artifacts::native_ui::KIND;
    let Some(kind) = kind.filter(changed_here) else {
        return Ok(None);
    };
    events::full(principal)?;
    let writer = Writer::of(principal, headers);
    native_ui::check_maker(app, &member.record, writer.turn, writer.tools).await?;
    let (data, read) = asked(&kind, body)?;
    let edit = Edit {
        by: writer.author(app).await?,
        expected: read,
        published: true,
    };
    if validate_only {
        checked(app, &member, id, data, &edit, &view.books.media)?;
        return Ok(Some(json!({ "valid": true })));
    }
    let access = render_spec::capable(app, headers);
    publish(app, &member, id, data, edit, access)
        .await
        .map(Some)
}
