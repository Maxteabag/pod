//! The talk of a call whose agent thinks behind the voice ([`crate::oracle::mind`]): what the
//! agent is still to be told of it, and what it wrote on its way to the voice.

use super::*;
use crate::oracle::mind::{self, Line};

/// How long after the last word of a transcript the agent is given what the user said. More
/// words after that reach it at once as well: they stop what it began.
const HEARD_AFTER_MS: i64 = 800;

#[derive(Debug, Clone, Default)]
pub(super) struct Talk {
    /// What the user said that the agent was not given yet.
    words: String,
    /// What the voice said and what the agent wrote since it was last told.
    lines: Vec<Line>,
    /// The voice's newest request for work. The agent hears the user itself, so this only names
    /// what its words answer.
    request: Option<String>,
}

/// What the agent is given next: the user's words, and the talk since their last ones.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Turn {
    pub words: String,
    pub talk: Vec<Line>,
}

impl Conversation {
    pub(super) fn thinks_behind(&self) -> bool {
        self.strategy == Strategy::AgentMind
    }

    /// Words of one side, as the transcript brings them.
    pub(super) fn mind_overhears(&mut self, of_user: bool, text: &str) {
        if !self.thinks_behind() {
            return;
        }
        if of_user {
            self.mind.words += text;
        } else if let Some(Line::Heard { text: said, cut }) = self.mind.lines.last_mut()
            && !*cut
        {
            *said += text;
        } else if !python::strip(text).is_empty() {
            self.mind.lines.push(Line::Heard {
                text: text.to_owned(),
                cut: false,
            });
        }
    }

    /// The user typed it into the call.
    pub(super) fn mind_reads(&mut self, text: &str, now: Now) {
        if self.thinks_behind() {
            if !self.mind.words.is_empty() {
                self.mind.words.push('\n');
            }
            self.mind.words += text;
            self.last_transcript = now.ms;
        }
    }

    /// The voice stopped because the user spoke.
    pub(super) fn mind_sees_the_cut(&mut self) {
        if let Some(Line::Heard { cut, .. }) = self.mind.lines.last_mut() {
            *cut = true;
        }
    }

    pub(super) fn mind_is_asked(&mut self, request: &str) {
        self.mind.request = Some(request.to_owned());
    }

    /// What the agent is to be given now, once: nothing while the user goes on talking, or
    /// where they said nothing since.
    pub fn mind_turn(&mut self, now: Now) -> Option<Turn> {
        if !self.thinks_behind()
            || self.held
            || self.closing
            || self.closed
            || python::strip(&self.mind.words).is_empty()
            || now.ms < self.last_transcript.saturating_add(HEARD_AFTER_MS)
        {
            return None;
        }
        // A later call of this thread that has a router does not route these words again.
        self.routed_revision = self.revision;
        self.checkpoint(now);
        Some(Turn {
            words: python::strip(&std::mem::take(&mut self.mind.words)).to_owned(),
            talk: std::mem::take(&mut self.mind.lines),
        })
    }

    /// Gives the voice what the agent wrote, whole and at once. Whether it went out: it does not
    /// while the call is put through to somebody else, or where the agent wrote that the voice
    /// needs nothing more.
    pub fn mind_wrote(&mut self, text: &str, wire: &mut dyn Wire) -> bool {
        if self.held || self.closing || self.closed || mind::is_silent(text) {
            return false;
        }
        let pieces = mind::pieces(text, APPEND_CHARS);
        for piece in &pieces {
            self.append_from_the_mind("commentary", piece, wire);
        }
        if !pieces.is_empty() {
            self.mind.lines.push(Line::Given {
                text: text.to_owned(),
            });
        }
        !pieces.is_empty()
    }

    /// Tells the voice a fact of the agent's work: that it is over, or that it did not come
    /// about.
    pub fn mind_state(&mut self, fact: &str, wire: &mut dyn Wire) {
        if !self.held && !self.closing && !self.closed {
            self.append_from_the_mind("thinking", fact, wire);
        }
    }

    fn append_from_the_mind(&mut self, kind: &str, content: &str, wire: &mut dyn Wire) {
        let mut event = self.append_event(kind, content);
        event["delegation_id"] = json!(self.mind.request);
        wire.voice(event);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Told(Vec<Value>);
    impl Wire for Told {
        fn hook(&mut self, _: Hook) {}
        fn voice(&mut self, said: Value) {
            self.0.push(said);
        }
        fn phone(&mut self, _: Value) {}
    }

    fn at(ms: i64) -> Now {
        Now { ms, wall_ms: ms }
    }

    fn call(strategy: Strategy) -> Conversation {
        let thread = Thread {
            thread_id: "thread",
            saved: &Value::Null,
            work: &[],
            contexts: &[],
            told: &[],
        };
        let begin = Begin {
            provider_session: "provider",
            principal: "phone",
            strategy,
            contact: "theo",
            direct_prefix: "direct",
            thread,
            ids: Ids::new("event-"),
        };
        Conversation::begin(begin, 0)
    }

    fn says(call: &mut Conversation, who: &str, text: &str, ms: i64) {
        let event = json!({ "type": format!("session.{who}_transcript.delta"), "delta": text,
            "event_id": format!("{who}-{ms}"), "start_ms": ms, "end_ms": ms });
        call.voice(&event, &mut Told::default(), at(ms));
    }

    #[test]
    fn the_agent_is_given_every_word_once_with_what_was_heard_since() {
        let mut call = call(Strategy::AgentMind);
        assert_eq!(call.mind_turn(at(5_000)), None);
        says(&mut call, "input", "Check the", 1_000);
        says(&mut call, "input", " build.", 1_500);
        assert_eq!(call.mind_turn(at(2_200)), None, "still talking");
        let first = call.mind_turn(at(2_300)).unwrap();
        assert_eq!(
            (first.words.as_str(), first.talk.len()),
            ("Check the build.", 0)
        );
        assert_eq!(call.mind_turn(at(9_000)), None, "given once");

        says(&mut call, "output", "On it, one", 2_400);
        says(&mut call, "output", " moment.", 2_600);
        let mut told = Told::default();
        let asked = json!({ "type": "session.delegation.created", "delegation": { "id": "d-1" } });
        call.voice(&asked, &mut told, at(2_700));
        assert!(call.wanted().is_empty() && call.routing() == 0, "no router");
        assert!(call.mind_wrote("The build is green.", &mut told));
        assert!(!call.mind_wrote("SILENT", &mut told));
        assert_eq!(told.0.len(), 1);
        assert_eq!(told.0[0]["type"], "session.commentary.append");
        assert_eq!(told.0[0]["content"], "The build is green.");
        assert_eq!(told.0[0]["delegation_id"], "d-1");

        says(&mut call, "output", "It's gr", 3_000);
        let cut = json!({ "type": "session.output_audio.interrupted" });
        call.voice(&cut, &mut told, at(3_100));
        says(&mut call, "input", "And the tests?", 3_200);
        let heard = |text: &str, cut| Line::Heard {
            text: text.into(),
            cut,
        };
        let given = Line::Given {
            text: "The build is green.".into(),
        };
        let second = call.mind_turn(at(4_000)).unwrap();
        assert_eq!(second.words, "And the tests?");
        assert_eq!(
            second.talk,
            [
                heard("On it, one moment.", false),
                given,
                heard("It's gr", true)
            ]
        );
    }

    #[test]
    fn what_is_typed_into_the_call_reaches_the_agent() {
        let mut call = call(Strategy::AgentMind);
        call.use_live_webrtc(false);
        let typed = json!({ "type": "session.thinking.append", "content": "Use port 8443" });
        call.phone(&typed.to_string(), &mut Told::default(), at(100));
        assert_eq!(call.mind_turn(at(900)).unwrap().words, "Use port 8443");
    }

    #[test]
    fn a_long_answer_is_given_whole() {
        let mut call = call(Strategy::AgentMind);
        let mut told = Told::default();
        let long = "word ".repeat(700);
        assert!(call.mind_wrote(&long, &mut told));
        assert_eq!(told.0.len(), 3);
        let said: Vec<&str> = told
            .0
            .iter()
            .filter_map(|one| one["content"].as_str())
            .collect();
        assert_eq!(said.join(" "), long.trim());
    }

    #[test]
    fn a_call_with_a_router_keeps_no_talk_for_an_agent() {
        let mut call = call(Strategy::Operator);
        says(&mut call, "input", "Check the build.", 1_000);
        assert_eq!(call.mind_turn(at(9_000)), None);
        assert!(call.mind.words.is_empty() && call.mind.lines.is_empty());
    }
}
