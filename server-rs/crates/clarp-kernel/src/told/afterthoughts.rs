//! What a turn is told of the agent's own afterthoughts: what the Host's checks said to the user in
//! the agent's chat, or changed in a reply of its, since the agent's tool last knew the chat.
//!
//! They ran outside the tool's session, so its record has none of it. It is told in the prompt of
//! the turn that begins, and nowhere else: neither the standing instruction nor anything said
//! before changes, so what the provider has cached of the session stays good.

use std::fmt::Write as _;

use crate::front_desk::ago;

/// One afterthought that reached the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Afterthought {
    /// A message of its own in the chat. `by` is the check that wrote it, by its word
    /// (`second_thought`).
    Said {
        at_ms: i64,
        by: String,
        text: String,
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
            Self::Said { by, text, .. } => {
                let by = by.replace('_', " ");
                format!("[{when}] Message to the user ({by}):\n{}", text.trim())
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
         your name. The user has what is below already, oldest first, but for what is marked as for \
         you alone. It counts as yours: stand by it, and where it is wrong, say so. It is \
         background for you, not a message to answer or to read aloud.",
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
            .find("[1 min ago] Message to the user (deep research):\nThe ferry is full on Sunday.")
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
}
