//! A send from a fluid call (feature `fluid_call_mode`): what the phone measured of the
//! agent's clips, joined with their words, for the agent's tool ([`clarp_kernel::fluid`]) and
//! for the voice timeline.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use axum::http::StatusCode;
use clarp_kernel::fluid::{CLIPS_MOST, Fluid, Heard, Waited};
use clarp_kernel::python;
use clarp_kernel::spoken::{Line, Meant, clip_meant};
use clarp_protocol::requests::SendRequest;
use serde_json::{Value, json};

use crate::edge::{ApiError, App};

const NOT_A_MODE: &str = "call_mode must be \"ping_pong\" or \"fluid\"";

/// What a send says of its fluid call. `lines` are the agent's own: a clip that is not among
/// them is another agent's or long gone, and is left out. Measurements that cannot be read
/// are left out too, since they must never cost the user their words.
pub(crate) fn of(request: &SendRequest, lines: &[Line]) -> Result<Option<Fluid>, ApiError> {
    match request.call_mode.as_deref().map(python::strip) {
        None | Some("" | "ping_pong") => return Ok(None),
        Some("fluid") => {}
        Some(_) => return Err(ApiError::plain(StatusCode::BAD_REQUEST, NOT_A_MODE)),
    }
    let told = request.heard_playback.as_ref().and_then(Value::as_array);
    let told = told.map_or(&[][..], Vec::as_slice);
    let mut heard: Vec<Heard> = told[told.len().saturating_sub(CLIPS_MOST)..]
        .iter()
        .filter_map(|clip| measured(clip, lines))
        .collect();
    if heard.len() < told.len() {
        eprintln!(
            "clarp-host: fluid call: {} of {} reported clips taken",
            heard.len(),
            told.len()
        );
    }
    // What the agent said after the last of these had not reached the phone, or was still
    // being made. The phone cannot report it, and the user has not heard it.
    let reported = |line: &Line| heard.iter().any(|one| one.clip_id == line.clip_id);
    if let Some(last) = lines
        .iter()
        .rposition(|line| line.clip_id.is_some() && reported(line))
    {
        let turn = lines[last].turn;
        let played = |line: &Line| {
            let said = line.played.as_deref();
            said.is_some_and(|said| said.starts_with("play-"))
        };
        let rest: Vec<Heard> = lines[last + 1..]
            .iter()
            .filter(|line| line.turn == turn && !played(line))
            .map(|line| Heard {
                clip_id: line.clip_id,
                text: line.text.clone(),
                ..Heard::default()
            })
            .collect();
        heard.extend(rest);
    }
    Ok(Some(Fluid {
        heard,
        ..Fluid::default()
    }))
}

pub(crate) fn research(
    app: &App,
    request: &SendRequest,
    agent: &crate::fleet::AgentRecord,
    device: Option<&str>,
    message: &str,
) -> Option<String> {
    app.mouth.thinkers.claim(
        app,
        request.fluid_thinker_id.as_deref()?,
        request.utterance_nonce.as_deref()?,
        agent,
        device,
        message,
    )
}

fn measured(clip: &Value, lines: &[Line]) -> Option<Heard> {
    let Ok(Meant::Clip(id)) = clip_meant(clip.get("clip_id")) else {
        return None;
    };
    let line = lines.iter().find(|line| line.clip_id == Some(id))?;
    Some(Heard {
        clip_id: Some(id),
        text: line.text.clone(),
        played_ms: clip["played_ms"].as_u64().unwrap_or(0),
        duration_ms: clip["duration_ms"].as_u64(),
        completed: clip["completed"].as_bool().unwrap_or(false),
        interrupted_at_ms: clip["interrupted_at_ms"].as_i64(),
    })
}

/// When the user's last words of a fluid call reached each agent, by its session, and when the
/// answer was first heard. Kept in memory: after a restart nothing is told of a wait.
#[derive(Default)]
pub(crate) struct Waits(Mutex<HashMap<String, Wait>>);

struct Wait {
    trace: String,
    asked_ms: i64,
    /// Since when no answer has begun to play: the first words that none was heard for.
    silent_from_ms: i64,
    heard_ms: Option<i64>,
}

impl Waits {
    /// What the user's next words tell of the wait before them.
    pub(crate) fn told(&self, session: &str, heard: &[Heard], now_ms: i64) -> Option<Waited> {
        let kept = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let wait = kept.get(session)?;
        let passed = |from: i64, to: i64| u64::try_from(to.saturating_sub(from)).unwrap_or(0);
        let listened_ms: u64 = heard.iter().map(|clip| clip.played_ms).sum();
        match wait.heard_ms {
            // An answer began to play and the phone tells of none of it: it was heard in a call
            // that has since ended, and how much of it is not known.
            Some(_) if heard.is_empty() => None,
            Some(at) => Some(Waited::Heard {
                waited_ms: passed(wait.asked_ms, at),
                listened_ms,
            }),
            // The phone heard something this Host was not told the beginning of.
            None if listened_ms > 0 => None,
            None => Some(Waited::Nothing {
                for_ms: passed(wait.silent_from_ms, now_ms),
            }),
        }
    }

    fn asked(&self, session: &str, trace: &str, now_ms: i64) {
        let mut kept = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let silent = kept.get(session).filter(|wait| wait.heard_ms.is_none());
        let silent_from_ms = silent.map_or(now_ms, |wait| wait.silent_from_ms);
        let wait = Wait {
            trace: trace.to_owned(),
            asked_ms: now_ms,
            silent_from_ms,
            heard_ms: None,
        };
        kept.insert(session.to_owned(), wait);
    }

    /// A clip of the turn `trace` began to play.
    pub(crate) fn heard(&self, session: &str, trace: Option<&str>, now_ms: i64) {
        let mut kept = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(wait) = kept.get_mut(session)
            && trace == Some(wait.trace.as_str())
        {
            wait.heard_ms.get_or_insert(now_ms);
        }
    }
}

/// Files what the agent was told in the voice timeline: one `fluid_clip` a clip, then the
/// `fluid_turn` with the user's words and what they did to a turn that ran. They share the
/// send's trace with the reply's playback.
pub(crate) fn filed(
    app: &App,
    (session, trace): (&str, &str),
    utterance: Option<&str>,
    said: &str,
    fluid: &Fluid,
    while_busy: Option<&str>,
) {
    app.mouth.waits.asked(session, trace, app.clock.now_ms());
    let row = |name: &str, text: &str, played: Option<u64>, detail: Value| {
        crate::voice_timeline::record(
            app,
            name,
            json!({ "session": session, "trace_id": trace, "utterance_id": utterance,
                "text": text, "duration_ms": played, "detail": detail }),
        );
    };
    for (place, clip) in fluid.heard.iter().enumerate() {
        let heard = clip.split().map(|(heard, _)| heard.chars().count());
        let detail = json!({ "place": place, "clip_id": clip.clip_id, "played_ms": clip.played_ms,
            "duration_ms": clip.duration_ms, "completed": clip.completed,
            "interrupted_at_ms": clip.interrupted_at_ms, "heard_chars": heard });
        row("fluid_clip", &clip.text, Some(clip.played_ms), detail);
    }
    row(
        "fluid_turn",
        said,
        None,
        json!({ "clips": fluid.heard.len(), "while_busy": while_busy, "waited": fluid.waited }),
    );
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn line(clip: Option<u64>, turn: u64, text: &str) -> Line {
        Line {
            clip_id: clip,
            turn,
            text: text.into(),
            ..Line::default()
        }
    }

    fn send(mode: Option<&str>, heard: Value) -> SendRequest {
        SendRequest {
            call_mode: mode.map(str::to_owned),
            heard_playback: Some(heard),
            ..SendRequest::default()
        }
    }

    #[test]
    fn only_a_fluid_send_is_fluid_and_an_unknown_mode_is_refused() {
        for mode in [None, Some(""), Some("ping_pong")] {
            assert_eq!(of(&send(mode, json!([])), &[]).unwrap(), None);
        }
        let empty = Some(Fluid::default());
        assert_eq!(of(&send(Some(" fluid "), json!([])), &[]).unwrap(), empty);
        assert_eq!(of(&send(Some("fluid"), json!("?")), &[]).unwrap(), empty);
        assert!(of(&send(Some("walkie"), json!([])), &[]).is_err());
    }

    #[test]
    fn measurements_take_the_words_of_the_agents_own_clips_alone() {
        let lines = [
            line(Some(7), 3, "First."),
            line(Some(8), 3, "Second one here."),
        ];
        let told = json!([
            { "clip_id": "7", "played_ms": 900, "duration_ms": 900, "completed": true },
            { "clip_id": 99, "played_ms": 5, "completed": true },
            { "played_ms": 5 }, "nonsense",
            { "clip_id": 8, "played_ms": 400, "duration_ms": null, "interrupted_at_ms": 1_000 },
        ]);
        let heard = of(&send(Some("fluid"), told), &lines)
            .unwrap()
            .unwrap()
            .heard;
        assert_eq!(heard.len(), 2);
        assert_eq!(
            (heard[0].text.as_str(), heard[0].completed),
            ("First.", true)
        );
        assert_eq!(heard[1].text, "Second one here.");
        assert_eq!((heard[1].played_ms, heard[1].duration_ms), (400, None));
        assert_eq!(heard[1].interrupted_at_ms, Some(1_000));
    }

    #[test]
    fn a_wait_ends_at_the_first_sound_of_the_newest_answer() {
        let waits = Waits::default();
        let nothing = |for_ms| Some(Waited::Nothing { for_ms });
        assert_eq!(waits.told("theo", &[], 0), None);
        waits.asked("theo", "one", 1_000);
        assert_eq!(waits.told("theo", &[], 4_000), nothing(3_000));
        assert_eq!(waits.told("mike", &[], 4_000), None);
        // Spoken over before any sound: the silence goes on, and a late clip does not end it.
        waits.asked("theo", "two", 4_000);
        waits.heard("theo", Some("one"), 4_500);
        waits.heard("theo", None, 4_500);
        assert_eq!(waits.told("theo", &[], 6_000), nothing(5_000));
        waits.heard("theo", Some("two"), 6_500);
        waits.heard("theo", Some("two"), 9_000);
        let part = Heard {
            played_ms: 700,
            ..Heard::default()
        };
        let told = Waited::Heard {
            waited_ms: 2_500,
            listened_ms: 1_400,
        };
        assert_eq!(
            waits.told("theo", &[part.clone(), part.clone()], 9_900),
            Some(told)
        );
        // Heard in the call before this one: a new call reports nothing of it.
        assert_eq!(waits.told("theo", &[], 9_900), None);
        // After an answer that was heard, a wait begins anew.
        waits.asked("theo", "three", 10_000);
        assert_eq!(waits.told("theo", &[], 10_800), nothing(800));
        assert_eq!(waits.told("theo", &[part], 10_800), None);
    }

    #[test]
    fn what_the_same_turn_had_yet_to_say_is_told_as_not_played() {
        let mut played = line(Some(9), 3, "Played before.");
        played.played = Some("play-ok".into());
        let lines = [
            line(Some(7), 3, "First."),
            line(Some(8), 3, "Cut here."),
            played,
            line(None, 3, "Still being made."),
            line(Some(10), 4, "Another turn."),
        ];
        let told = json!([{ "clip_id": 8, "played_ms": 100, "duration_ms": 900 }]);
        let heard = of(&send(Some("fluid"), told), &lines)
            .unwrap()
            .unwrap()
            .heard;
        let words: Vec<(&str, u64)> = heard
            .iter()
            .map(|one| (one.text.as_str(), one.played_ms))
            .collect();
        assert_eq!(words, [("Cut here.", 100), ("Still being made.", 0)]);
    }
}
