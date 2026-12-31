//! What an agent has of the persona it goes by, and how it follows a change of it.
//!
//! An agent is written down with a copy of its persona's way of speaking, voices and look.
//! When the persona is changed, what the agent still has as the persona had it changes with
//! it; what was given to the agent itself stays the agent's.

use clarp_speech::listen::strip;
use serde_json::{Map, Value};

use crate::{python, said, voices};

/// The parts of a persona that an agent has a copy of.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Worn {
    pub personality: String,
    pub voice_id: String,
    pub avatar_symbol: String,
    /// The digest of the picture.
    pub avatar: Option<String>,
}

impl Worn {
    /// What the agent has once its persona, which was `before`, is `now`.
    #[must_use]
    pub fn following(&self, before: &Self, now: &Self) -> Self {
        let mut next = self.clone();
        let (own, was, is) = (
            strip(&self.personality),
            strip(&before.personality),
            strip(&now.personality),
        );
        // An agent without a way of speaking of its own speaks as its persona does. A persona
        // without one says nothing of how its agent speaks: an app may change its voice or its
        // look and leave this out, and the agent's words are never taken away for that.
        if was != is && !is.is_empty() && (own.is_empty() || own == was) {
            next.personality = is.to_string();
        }
        if let Some(voice_id) = voices_following(&self.voice_id, &before.voice_id, &now.voice_id) {
            next.voice_id = voice_id;
        }
        // A picture is shown in place of a symbol, so the two are followed together: a new
        // picture of the persona's never hides a symbol the agent was given.
        let look = |of: &Self| (strip(&of.avatar_symbol).to_string(), of.avatar.clone());
        if look(before) != look(now) && look(self) == look(before) {
            (next.avatar_symbol, next.avatar) = look(now);
        }
        next
    }
}

/// The agent's voices after the persona's changed, engine by engine; `None`: as they were.
fn voices_following(own: &str, before: &str, now: &str) -> Option<String> {
    let map = |stored: &str| -> Map<String, Value> {
        said::voice_map(Some(voices::assignment_map(stored).as_ref()))
            .into_iter()
            .map(|(engine, voice)| (engine, Value::String(voice)))
            .collect()
    };
    let (own, before, now) = (map(own), map(before), map(now));
    let mut next = own.clone();
    for engine in before.keys().chain(now.keys()) {
        if own.get(engine) != before.get(engine) {
            continue;
        }
        match now.get(engine) {
            Some(voice) => next.insert(engine.clone(), voice.clone()),
            None => next.remove(engine),
        };
    }
    (next != own).then(|| python::sorted_ascii(&Value::Object(next)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn worn(personality: &str, voice_id: &str, symbol: &str, avatar: Option<&str>) -> Worn {
        Worn {
            personality: personality.to_string(),
            voice_id: voice_id.to_string(),
            avatar_symbol: symbol.to_string(),
            avatar: avatar.map(str::to_string),
        }
    }

    #[test]
    fn a_copy_of_the_persona_follows_every_change_of_it() {
        let before = worn(
            "Curious.",
            r#"{"cartesia":"c1","gemini":"Kore"}"#,
            "star",
            None,
        );
        let now = worn("Dry.", r#"{"gemini":"Puck"}"#, "bolt", Some("face"));
        assert_eq!(before.following(&before, &now), now);
    }

    #[test]
    fn an_edit_that_leaves_out_the_way_of_speaking_never_takes_the_agents_away() {
        let now = worn("", r#"{"gemini":"Puck"}"#, "bolt", Some("face"));
        for (persona, agent) in [
            // The persona never had one, and the agent was given its own.
            ("", "Its own."),
            // The persona had one: the agent's copy of it, and one of the agent's own.
            ("Curious.", "Curious."),
            ("Curious.", "Its own."),
        ] {
            let before = worn(persona, r#"{"gemini":"Kore"}"#, "star", None);
            let own = worn(agent, r#"{"gemini":"Kore"}"#, "star", None);
            assert_eq!(
                own.following(&before, &now),
                worn(agent, r#"{"gemini":"Puck"}"#, "bolt", Some("face")),
                "{persona:?} {agent:?}: the voice and the look follow, the words stay"
            );
        }
    }

    #[test]
    fn what_the_agent_was_given_itself_stays() {
        let before = worn(
            "Curious.",
            r#"{"cartesia":"c1","gemini":"Kore"}"#,
            "star",
            None,
        );
        let now = worn(
            "Dry.",
            r#"{"cartesia":"c2","gemini":"Puck"}"#,
            "",
            Some("face"),
        );
        let own = worn(
            "Its own.",
            r#"{"cartesia":"mine","gemini":"Kore"}"#,
            "moon",
            None,
        );
        assert_eq!(
            own.following(&before, &now),
            worn(
                "Its own.",
                r#"{"cartesia":"mine","gemini":"Puck"}"#,
                "moon",
                None
            ),
            "only the voice it had of the persona is another"
        );
    }

    #[test]
    fn an_agent_without_a_way_of_speaking_takes_the_one_its_persona_is_given() {
        let bare = worn("", "", "", None);
        let now = worn("Dry.", "", "", None);
        assert_eq!(bare.following(&bare, &now).personality, "Dry.");
        let before = worn("Curious.", "", "", None);
        assert_eq!(bare.following(&before, &now).personality, "Dry.");
    }

    #[test]
    fn nothing_changes_where_the_persona_did_not() {
        let persona = worn("Curious.", r#"{"cartesia":"c1"}"#, "star", None);
        let stored = worn(" Curious. ", "plain-id", "", None);
        assert_eq!(stored.following(&persona, &persona), stored);
    }
}
