use super::*;

/// A saved clip has no chat, active speaker, call, retention job or herald answer.
/// Use the same engines and repeat suppression as dictation, without those effects.
pub(crate) async fn recording(
    app: &App,
    audio: axum::body::Bytes,
    kind: &str,
) -> Result<(String, String, Vec<(usize, String)>), &'static str> {
    use crate::voice::organization::{self, Route};
    let ears = &app.ears;
    let directory = app.fleet.directory();
    let (_, language) = spoken_to(&directory, None, &ears.language);
    let selected = directory
        .setting(ENGINE_KEY)
        .is_some_and(clarp_kernel::voice_profile::local_input);
    let local_only = match app.mouth.speech_route(None) {
        Route::Unavailable => return Err("speech_policy_unavailable"),
        Route::Managed(endpoint) if !selected => {
            let heard = endpoint
                .transcribe(audio, kind.to_owned())
                .await
                .map_err(|_| "managed_speech_unavailable")?;
            return Ok((
                organization::ENGINE.into(),
                heard::joined(&heard.segments),
                vec![],
            ));
        }
        Route::Managed(_) | Route::LocalOnly => true,
        Route::Personal => false,
    };
    let long = ears.long_model(&directory, &audio, kind).await;
    let mut plan = ears.order("", &[], &directory, long);
    // Only the selected engine may receive the audio remotely. Even the
    // short-clip default is not a fallback for a different long-form service.
    if let Some(local) = ears.own_id() {
        plan.order.fallbacks.push(local);
    }
    plan.order.fallbacks.extend(
        ears.inventory
            .models()
            .iter()
            .filter_map(|m| m["id"].as_str())
            .filter(|id| !heard::is_cloud(id))
            .map(str::to_owned),
    );
    let own = ears.own_id();
    let (mut order, _) = plan.order.chat_order(own.as_deref());
    if local_only {
        clarp_heard::filter_local_only_order(&mut order, own.is_some(), heard::is_cloud)
            .map_err(|_| "local_speech_unavailable")?;
    }
    let mut order = engine_order::ChatOrder::new(order);
    while let Some((engine, more)) = order.attempt() {
        let (result, observation) =
            chat_attempt(app, ears, engine, &language, "", (&audio, kind), more).await;
        if let Ok(said) = result {
            let name = if engine.is_empty() {
                own.as_deref().unwrap_or("local")
            } else {
                engine
            };
            return Ok((
                name.to_owned(),
                heard::joined(&said.segments),
                observation.speaker_segments,
            ));
        }
        order.failed(engine, observation.sent());
    }
    Err("speech_unavailable")
}
