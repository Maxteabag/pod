//! `PATCH /artifacts/<id>` of an audio artifact: its chapters and how they are grouped, changed
//! in place by the user or by the agent that made it. The recording stays what was published.

use super::*;

const FIELDS: [&str; 4] = ["title", "summary", "payload", "payload_patch"];
const PAYLOAD: [&str; 4] = [
    "chapters",
    clarp_artifacts::model::AUDIO_SECTIONS,
    "author",
    "thumbnail_url",
];

fn bad(message: impl Into<String>) -> ApiError {
    refused(StatusCode::BAD_REQUEST, message)
}

/// The change that is asked for, as a patch of the artifact.
fn asked(body: &[u8]) -> Result<Value, ApiError> {
    let mut fields = object(body)?;
    if let Some(other) = fields.keys().find(|key| !FIELDS.contains(&key.as_str())) {
        return Err(bad(format!(
            "{other} cannot be changed here: send {}",
            FIELDS.join(", ")
        )));
    }
    if let Some(part) = fields.remove("payload")
        && fields.insert("payload_patch".into(), part).is_some()
    {
        return Err(bad("provide payload or payload_patch, not both"));
    }
    if let Some(patch) = fields.get("payload_patch") {
        let patch = patch
            .as_object()
            .ok_or_else(|| bad("payload must be an object"))?;
        if let Some(other) = patch.keys().find(|key| !PAYLOAD.contains(&key.as_str())) {
            return Err(bad(format!(
                "payload {other} of a published recording cannot be changed here: send {}",
                PAYLOAD.join(", ")
            )));
        }
    }
    Ok(Value::Object(fields))
}

/// The answer of the change; `None` where `id` is no audio artifact.
pub(super) async fn edited(
    app: &App,
    id: &str,
    body: &[u8],
    principal: &Principal,
    headers: &HeaderMap,
    validate_only: bool,
) -> Result<Option<Value>, ApiError> {
    let reader = crate::bound_privacy::reader_of(app, Some(principal), headers).await?;
    let mut fleet = Fleet::of(app);
    if fleet.holder(id, false).is_none() {
        libraries::load_owners(app, &reader, "").await?;
        fleet = Fleet::of(app);
    }
    let Some(member) = fleet.holder(id, false).cloned() else {
        return Ok(None);
    };
    let view = member.agent.view();
    let audio = view.books.artifacts.get(id);
    if audio.is_none_or(|artifact| artifact.kind != "audio") {
        return Ok(None);
    }
    events::full(principal)?;
    if !crate::bound_privacy::may_read(&reader, &member.record) {
        return Err(crate::bound_privacy::words_refused(&member.record.persona));
    }
    let turn = headers
        .get(crate::turn_identity::HEADER)
        .and_then(|value| value.to_str().ok());
    let tools = *principal == Principal::Tools;
    native_ui::check_maker(app, &member.record.session, turn, tools)
        .await
        .map_err(|why| match why.status() {
            StatusCode::FORBIDDEN => refused(
                StatusCode::FORBIDDEN,
                "only the user or the agent that made this audio may change it",
            ),
            _ => why,
        })?;
    let data = asked(body)?;
    if validate_only {
        native_ui::update(app, &member, id, data, true).await?;
        return Ok(Some(json!({ "valid": true })));
    }
    let done = ask_agent(
        &member,
        Want::Update {
            artifact_id: id.to_owned(),
            data,
        },
    )
    .await?;
    let artifact = shown(app, done.artifact, "", render_spec::Access::default()).await;
    Ok(Some(
        json!({ "artifact": artifact, "changed": done.changed }),
    ))
}
