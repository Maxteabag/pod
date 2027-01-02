//! Whole-file and repair uploads from the saved recording worker.
use super::*;

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct JanitorTranscript {
    pub engine: String,
    pub raw: String,
    pub speakers: Vec<(usize, String)>,
    pub times: Vec<(f64, f64, String)>,
    /// The first permitted engine, when a later local engine heard this clip.
    pub backup_for: Option<String>,
}

/// A label has meaning only within the recording on which it was assigned.
#[derive(Clone, Copy)]
pub(crate) enum RecordingUpload {
    Whole {
        allow_split: bool,
        after_timeout: bool,
    },
    Part {
        after_timeout: bool,
    },
}

/// Preserve the original service selection for managed, local-only and
/// dedicated long-form routes. Both Scribe adapters share the batch transport.
pub(crate) fn split_for_janitor(app: &App, agent_id: &str) -> bool {
    let directory = app.fleet.directory();
    let Some(member) = directory
        .janitor(agent_id)
        .filter(|m| m.record.agent_id == agent_id && m.record.archived_at_ms.is_none())
    else {
        return false;
    };
    if !member.record.speaks_to_cloud()
        || !matches!(
            app.mouth.speech_route(Some(&member.record)),
            crate::voice::organization::Route::Personal
        )
    {
        return false;
    }
    let (own, _) = spoken_to(&directory, Some(member), &app.ears.language);
    if own.is_empty()
        && directory
            .setting(LONG_FORM_MODEL_KEY)
            .is_some_and(|s| !s.trim().is_empty())
    {
        return false;
    }
    matches!(
        app.ears
            .order("", &own, &directory, "")
            .order
            .model
            .as_str(),
        SCRIBE | SCRIBE_V3
    )
}

/// A stored file already belongs to a specific Janitor. It has no request
/// body, client retry cache, current chat, or voice timeline.
pub(crate) async fn transcribe_for_janitor(
    app: &App,
    agent_id: &str,
    audio: axum::body::Bytes,
    kind: &str,
    primary_only: bool,
    upload: RecordingUpload,
) -> Result<JanitorTranscript, &'static str> {
    let directory = app.fleet.directory();
    let member = directory
        .janitor(agent_id)
        .filter(|m| m.record.agent_id == agent_id && m.record.archived_at_ms.is_none())
        .ok_or("janitor_unavailable")?;
    let route = app.mouth.speech_route(Some(&member.record));
    let destination = upload::destination(app, &directory, Some(member), route, "", false)
        .map_err(|_| "speech_policy_unavailable")?;
    if let Some(managed) = destination {
        let (said, report) = managed
            .hear(app, &audio, kind)
            .await
            .map_err(|_| "managed_speech_unavailable")?;
        return Ok(JanitorTranscript {
            engine: report["effective_engine"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            raw: heard::kept(&heard::joined(&said.segments)),
            speakers: Vec::new(),
            times: Vec::new(),
            backup_for: None,
        });
    }
    let (result, _) = hear_session(
        app,
        &directory,
        Some(member),
        "",
        None,
        Some(Saved {
            primary_only,
            upload,
        }),
        (&audio, kind),
    )
    .await
    .map_err(|(status, body)| {
        if status == StatusCode::UNPROCESSABLE_ENTITY && body["error"] == language_set::UNSUPPORTED
        {
            language_set::UNSUPPORTED
        } else if status == StatusCode::GATEWAY_TIMEOUT && body["error"] == "speech_upload_timeout"
        {
            "speech_upload_timeout"
        } else if status == StatusCode::PAYLOAD_TOO_LARGE && body["error"] == "retry_smaller" {
            "retry_smaller"
        } else {
            "speech_unavailable"
        }
    })?;
    Ok(JanitorTranscript {
        engine: result.engine,
        raw: heard::kept(&heard::joined(&result.said.segments)),
        speakers: result.speakers,
        times: result.times,
        backup_for: result.backup_for,
    })
}
