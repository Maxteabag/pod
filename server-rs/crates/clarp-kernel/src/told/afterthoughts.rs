//! What a turn is told of the agent's own afterthoughts: what the Host's checks said to the user in
//! the agent's chat, or changed in a reply of its, since the agent's tool last knew the chat; and
//! what they left for the agent to say. Of each it is told how it reached the user, as far as that
//! is known, since in a call much of what is meant for the ear is never heard.
//!
//! They ran outside the tool's session, so its record has none of it. It is told in the prompt of
//! the turn that begins, and nowhere else: neither the standing instruction nor anything said
//! before changes, so what the provider has cached of the session stays good.

use std::fmt::Write as _;

use crate::front_desk::ago;
use crate::spoken::Aloud;

/// How a message of a check reached the user.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Reached {
    /// As text in the chat.
    #[default]
    Chat,
    /// It was besides to be said aloud in a call, and that is how far it was heard. `parts` are the
    /// measurements of the phone, where it sent them, a line each.
    Call { heard: Aloud, parts: Vec<String> },
    /// The voice that holds a live call was given it to say, besides the text in the chat.
    Voice,
    /// Not at all: it was left for the agent to say in its answer.
    LeftToSay,
}

/// One afterthought.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Afterthought {
    /// A message of its own. `by` is the check that wrote it, by its word (`second_thought`).
    Said {
        at_ms: i64,
        by: String,
        text: String,
        reached: Reached,
        /// What the check told the agent alone.
        for_agent: String,
    },
    /// A reply was corrected in place: how it reads now, and why.
    Edited {
        at_ms: i64,
        text: String,
        reason: String,
        for_agent: String,
    },
}

impl Reached {
    /// How it reached them, and what the phone measured of it.
    fn written(&self) -> (&'static str, String) {
        let how = match self {
            Self::Chat => "They have it as text in the chat:",
            Self::Voice => {
                "It is text in the chat, and the voice that speaks for you in the live call was \
                 given it to say:"
            }
            Self::Call { heard, .. } => match heard {
                Aloud::Heard => {
                    "They heard it in the call, to its end, and it is text in the chat:"
                }
                Aloud::Cut => {
                    "It was to be said aloud in the call and was cut off, so they have not heard \
                     all of it. It is text in the chat, which they may not have read:"
                }
                Aloud::NotPlayed => {
                    "It was to be said aloud in the call and was never played: they have not \
                     heard it. It is text in the chat, which they may not have read:"
                }
                Aloud::Waiting => {
                    "It is being said aloud in the call right now, before your answer is: do not say \
                     it again. Should they not hear it after all, that is seen to. It is also text \
                     in the chat:"
                }
            },
            Self::LeftToSay => "They were not told it:",
        };
        let parts = match self {
            Self::Call { heard, parts } if *heard != Aloud::Heard => {
                parts.iter().map(|part| format!("\n{part}")).collect()
            }
            _ => String::new(),
        };
        (how, parts)
    }
}

impl Afterthought {
    fn at_ms(&self) -> i64 {
        match self {
            Self::Said { at_ms, .. } | Self::Edited { at_ms, .. } => *at_ms,
        }
    }

    fn written(&self, now_ms: i64) -> String {
        let when = ago(now_ms - self.at_ms());
        let (Self::Said { for_agent, .. } | Self::Edited { for_agent, .. }) = self;
        let alone = match for_agent.trim() {
            "" => String::new(),
            told => format!("\n(For you alone; the user has not seen this:)\n{told}"),
        };
        let seen = match self {
            Self::Said {
                by, text, reached, ..
            } => {
                let (by, text) = (by.replace('_', " "), text.trim());
                if *reached == Reached::LeftToSay {
                    format!(
                        "[{when}] Not said to the user yet ({by}). It is left for you to say in \
                         this answer, in your own words, where it still fits:\n{text}"
                    )
                } else {
                    let (how, parts) = reached.written();
                    format!("[{when}] Message to the user ({by}). {how}\n{text}{parts}")
                }
            }
            Self::Edited { text, reason, .. } => {
                let why = match reason.trim() {
                    "" => String::new(),
                    reason => format!(" Why: {reason}"),
                };
                format!(
                    "[{when}] Your reply was corrected in place before the user opened it. They \
                     read this in its stead, and can open your first version as its edit \
                     history.{why}\n{}",
                    text.trim()
                )
            }
        };
        seen + &alone
    }
}

/// The block that tells them, in the order they came. `None` where there are none.
pub fn afterthoughts(mut told: Vec<Afterthought>, now_ms: i64) -> Option<String> {
    if told.is_empty() {
        return None;
    }
    told.sort_by_key(Afterthought::at_ms);
    let mut block = String::from(
        "<clarp-afterthoughts>\n\
         Since your last turn, checks that ran outside this session followed up on this chat in \
         your name. They are below, oldest first, each with how it reached the user. All of it \
         counts as yours: stand by it, and where it is wrong, say so. What they have read or heard \
         is background for you: do not repeat it. What they have not heard, or were not told yet, \
         is yours to judge: where it still matters, work it into your answer; else leave it.",
    );
    for one in &told {
        let _ = write!(block, "\n\n{}", one.written(now_ms));
    }
    block.push_str("\n</clarp-afterthoughts>");
    Some(block)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn what_piled_up_is_one_block_in_the_order_it_came() {
        assert_eq!(afterthoughts(Vec::new(), 0), None);
        let block = afterthoughts(
            vec![
                Afterthought::Said {
                    at_ms: 120_000,
                    by: "deep_research".into(),
                    text: " The ferry is full on Sunday. ".into(),
                    reached: Reached::Chat,
                    for_agent: " Seats are in /srv/ferry/seats.csv. ".into(),
                },
                Afterthought::Edited {
                    at_ms: 60_000,
                    text: "The ferry leaves at nine.".into(),
                    reason: "winter timetable".into(),
                    for_agent: String::new(),
                },
            ],
            180_000,
        )
        .unwrap();
        assert_eq!(block.matches("<clarp-afterthoughts>").count(), 1);
        assert!(block.ends_with("\n</clarp-afterthoughts>"));
        let edited = block.find("[2 min ago] Your reply was corrected").unwrap();
        let said = block
            .find(
                "[1 min ago] Message to the user (deep research). They have it as text in the \
                 chat:\nThe ferry is full on Sunday.",
            )
            .unwrap();
        assert!(edited < said, "{block}");
        // What is for the agent alone is marked so, once, by the message it came with.
        assert!(
            block.contains(
                "full on Sunday.\n(For you alone; the user has not seen this:)\n\
                 Seats are in /srv/ferry/seats.csv.\n</clarp-afterthoughts>"
            ),
            "{block}"
        );
        assert_eq!(block.matches("(For you alone").count(), 1, "{block}");
        assert!(
            block.contains("Why: winter timetable\nThe ferry leaves at nine."),
            "{block}"
        );
    }

    /// Each says what is true of it: what was never heard is not told as something the user has.
    #[test]
    fn each_is_told_with_how_it_reached_the_user() {
        let told = |reached: Reached| {
            let one = Afterthought::Said {
                at_ms: 0,
                by: "second_thought".into(),
                text: "The ferry is full.".into(),
                reached,
                for_agent: String::new(),
            };
            afterthoughts(vec![one], 60_000).unwrap()
        };
        let call = |heard| {
            told(Reached::Call {
                heard,
                parts: vec!["- Not played: \"The ferry is full.\"".into()],
            })
        };
        let unheard = call(Aloud::NotPlayed);
        assert!(unheard.contains("they have not heard it"), "{unheard}");
        assert!(unheard.contains("- Not played: "), "{unheard}");
        assert!(call(Aloud::Cut).contains("have not heard all of it"));
        assert!(call(Aloud::Waiting).contains("before your answer is: do not say it again"));
        let heard = call(Aloud::Heard);
        assert!(heard.contains("They heard it in the call"), "{heard}");
        assert!(!heard.contains("- Not played"), "{heard}");
        let left = told(Reached::LeftToSay);
        assert!(left.contains("Not said to the user yet"), "{left}");
        assert!(!left.contains("Message to the user"), "{left}");
        for block in [unheard, heard, left, told(Reached::Chat)] {
            assert!(!block.contains("The user has what is below"), "{block}");
        }
    }
}
