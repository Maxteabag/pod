//! What the video player shows over the picture: dictation, waiting voice clips and the agent's work.
use super::*;

pub(super) fn clear_overlay_bridge(bridge: &PlaybackBridge<'_>) {
    bridge.set_voice_recording(false);
    bridge.set_voice_transcribing(0);
    bridge.set_voice_label(SharedString::new());
    bridge.set_audio_queue_count(0);
    bridge.set_audio_queue_playing(false);
    bridge.set_audio_queue_label(SharedString::new());
    bridge.set_work_active(false);
    bridge.set_work_label(SharedString::new());
    bridge.set_work_progress(-1.0);
}

/// Computes determinate plan progress `(done, total)` from the active turn's latest plan item.
fn plan_progress(engine: &clarp_engine::Engine, session: &str) -> Option<(usize, usize)> {
    let view = engine.live_view(session).filter(|_| engine.live_active(session))?;
    for item in view.items().into_iter().rev() {
        let Some(steps) = item
            .get("plan")
            .and_then(|p| p.get("steps"))
            .and_then(|s| s.as_array())
        else {
            continue;
        };
        if steps.is_empty() {
            continue;
        }
        let done = steps
            .iter()
            .filter_map(|s| s.as_object())
            .filter(|s| s.get("status").and_then(|v| v.as_str()) == Some("completed"))
            .count();
        return Some((done, steps.len()));
    }
    None
}

/// Updates the video player's live overlays (voice recording/transcription waves,
/// audio queue waiting to play, and the agent's working progress bar).
pub fn refresh_overlays(app: &crate::App) {
    let session = NOW.with(|now| {
        now.borrow()
            .as_ref()
            .filter(|p| p.kind == Kind::Video)
            .map(|p| p.session.clone())
    });
    let Some(video_session) = session else { return };
    let Some(window) = crate::window() else { return };
    let bridge = window.global::<PlaybackBridge>();

    // 1. Voice recording & transcription waves.
    let (recording, transcribing, queue_count, audio_playing, audio_paused) = platform::audio::with(|audio| {
        (
            audio.recording(),
            audio.transcriptions_in_flight(),
            audio.queued_clips() as i32,
            audio.playing(),
            audio.paused(),
        )
    })
    .unwrap_or((false, 0, 0, false, false));

    let voice_label = if recording {
        // i18n: video overlay, badge while voice dictation is recording
        clarp_core::tr!("Listening…")
    } else if transcribing == 1 {
        // i18n: video overlay, badge while one voice recording is being transcribed
        clarp_core::tr!("Transcribing…")
    } else if transcribing > 1 {
        // i18n: video overlay, badge while several voice recordings are being transcribed; {} is how many
        clarp_core::tr!("{} transcribing…", transcribing)
    } else {
        String::new()
    };

    // 2. Audio queue (clips waiting to play / currently playing).
    let audio_active = audio_playing || audio_paused;
    let audio_queue_label = match (audio_playing, audio_paused, queue_count) {
        (true, _, 0) => {
            // i18n: video overlay, badge when an agent voice clip is playing
            clarp_core::tr!("Voice playing")
        }
        (true, _, 1) => {
            // i18n: video overlay, badge when an agent voice clip is playing and 1 clip waits
            clarp_core::tr!("Voice playing, 1 waiting")
        }
        (true, _, n) => {
            // i18n: video overlay, badge when an agent voice clip is playing and several clips wait; {} is how many
            clarp_core::tr!("Voice playing, {} waiting", n)
        }
        (false, true, 0) => {
            // i18n: video overlay, badge when an agent voice clip is paused
            clarp_core::tr!("Voice paused")
        }
        (false, true, n) => {
            // i18n: video overlay, badge when an agent voice clip is paused and clips wait; {} is how many
            clarp_core::tr!("Voice paused, {} waiting", n)
        }
        (false, false, 1) => {
            // i18n: video overlay, badge when 1 agent voice clip is queued to play
            clarp_core::tr!("1 audio clip waiting")
        }
        (false, false, n) if n > 1 => {
            // i18n: video overlay, badge when several agent voice clips are queued to play; {} is how many
            clarp_core::tr!("{} audio clips waiting", n)
        }
        _ => String::new(),
    };

    // 3. Agent's working progress bar.
    let (work_active, work_label, work_progress) = {
        let engine = app.engine.borrow();
        let target = if !video_session.is_empty() {
            video_session.as_str()
        } else {
            engine.selected_session()
        };
        if target.is_empty() {
            (false, String::new(), -1.0f32)
        } else {
            let agent = engine.roster().find(target);
            let busy = agent.is_some_and(|a| a.busy);
            let (live_text, live_busy, _, _) = crate::live_view::status(&engine, target);
            let active = busy || live_busy;
            if !active {
                (false, String::new(), -1.0f32)
            } else {
                let name = agent
                    .map(|a| a.persona.as_str())
                    .filter(|n| !n.is_empty())
                    .unwrap_or(target);
                let plan = plan_progress(&engine, target);
                let base_text = if !live_text.is_empty() {
                    live_text
                } else {
                    // i18n: video overlay, fallback working status for an agent
                    clarp_core::tr!("Working…")
                };
                let label = match plan {
                    Some((done, total)) if total > 0 => {
                        // i18n: video overlay, working progress with step count; {0} agent name, {1} status, {2} done, {3} total
                        clarp_core::tr!("{0}: {1}, {2}/{3}", name, base_text, done, total)
                    }
                    _ => format!("{name}: {base_text}"),
                };
                let progress = match plan {
                    Some((done, total)) if total > 0 => (done as f32 / total as f32).clamp(0.0, 1.0),
                    _ => -1.0,
                };
                (true, label, progress)
            }
        }
    };

    let prev_anim = bridge.get_voice_recording()
        || bridge.get_voice_transcribing() > 0
        || bridge.get_work_active();
    let next_anim = recording || transcribing > 0 || work_active;

    bridge.set_voice_recording(recording);
    bridge.set_voice_transcribing(transcribing);
    bridge.set_voice_label(voice_label.into());
    bridge.set_audio_queue_count(queue_count);
    bridge.set_audio_queue_playing(audio_active);
    bridge.set_audio_queue_label(audio_queue_label.into());
    bridge.set_work_active(work_active);
    bridge.set_work_label(work_label.into());
    bridge.set_work_progress(work_progress);
    floating::overlays(&bridge);

    if prev_anim != next_anim {
        crate::motion::sync_now();
    }
}
