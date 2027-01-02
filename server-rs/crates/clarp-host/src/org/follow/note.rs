//! What a turn about a change wrote, as the agent's owner is shown it: on a card in the agent's
//! chat.
//!
//! The turn read what others wrote, so what it made of that is told to no agent, and not to its
//! own conversation either. The card has two sides ([`Card`]): the owner reads what was written,
//! and the agent reads that there is such a card, and what it is about by its ids alone.

use clarp_kernel::artifacts::history::Author;
use clarp_kernel::artifacts::shared::Says;
use clarp_org::{RoomAction, plain_name, quoted};
use serde_json::{Map, Value, json};

use crate::fleet::Member;
use crate::org::card::Card;
use crate::org::rooms::approval;
use crate::org::says::in_quotes;

/// What a turn answered in the end.
pub(super) enum Said {
    /// It was for the owner alone.
    ToTheOwner(String),
    /// It was for a room, and `failed` is why it did not get there.
    InARoom {
        room: String,
        reply: String,
        failed: Option<String>,
    },
}

/// What a turn wrote, and what it was about.
pub(super) struct Note<'a> {
    pub org_id: &'a str,
    /// What the organization is called, where that is known here.
    pub org: Option<String>,
    /// What it was about, for the apps: ids alone.
    pub named: &'a Value,
    /// The same in the Host's words, for the agent.
    pub what: &'a str,
    /// The same for its owner, who reads what it is called.
    pub called: &'a str,
    /// Whose words it has, for its owner. Empty: of nobody that is known.
    pub by: &'a str,
    pub said: Option<Said>,
    /// What went out in the turn, each with its artifact's id.
    pub done: &'a [(String, RoomAction)],
}

impl Note<'_> {
    /// The organization, for the owner.
    fn there(&self) -> String {
        let called = self.org.as_deref().map(plain_name);
        called.unwrap_or_else(|| "an organization".to_owned())
    }

    /// What the owner reads.
    fn text(&self, persona: &str) -> String {
        let by = match self.by {
            "" => String::new(),
            by => format!(", by {by}"),
        };
        let mut parts = vec![format!(
            "*From {}. {} read {}{by}.*",
            self.there(),
            plain_name(persona),
            self.called,
        )];
        match &self.said {
            Some(Said::ToTheOwner(reply)) => parts.push(reply.trim().to_owned()),
            Some(Said::InARoom {
                room,
                reply,
                failed,
            }) => {
                let room = in_quotes(room).en;
                parts.push(match failed {
                    None => format!("It said in the room {room}:"),
                    Some(why) => format!("It could not say this in the room {room} ({why}):"),
                });
                parts.push(quoted(reply.trim()));
            }
            None => {}
        }
        for (id, done) in self.done {
            match done {
                RoomAction::Publish { title, content } => {
                    parts.push(format!("It published {}:", in_quotes(title).en));
                    parts.push(quoted(content.trim()));
                }
                RoomAction::Change { was, now, .. } => {
                    let it = match self.named["artifact_id"].as_str() == Some(id.as_str()) {
                        true => "this",
                        false => "another artifact there",
                    };
                    parts.push(format!("It changed {it}. There stood:"));
                    parts.push(quoted(was));
                    parts.push("Now there stands:".to_owned());
                    parts.push(quoted(now));
                }
                RoomAction::ListFiles
                | RoomAction::ReadFile { .. }
                | RoomAction::ReadMessages { .. }
                | RoomAction::SearchMessages { .. }
                | RoomAction::SearchArtifacts { .. }
                | RoomAction::ReadArtifact { .. } => {}
            }
        }
        // A picture is fetched by whoever is shown it, and what stands in its address goes along.
        // Words that others' led to do not get to do that: it is shown as it is written.
        parts.join("\n\n").replace("![", "\\![")
    }

    /// What the card says to its agent, and what both sides of it have in common.
    fn neutral(&self, persona: &str) -> Says {
        let content = format!(
            "This is about {} in the organization {}. What was written about it is for your owner \
             to read.",
            self.what, self.org_id
        );
        Says {
            kind: "document".to_owned(),
            title: format!("{} on a change in {}", plain_name(persona), self.org_id),
            summary: format!("From the organization {}: {}.", self.org_id, self.what),
            version_label: String::new(),
            payload: self.payload(&content),
            page: None,
        }
    }

    /// What it says to its owner.
    fn owners(&self, persona: &str) -> Says {
        let there = self.there();
        Says {
            title: format!("{} on a change in {there}", plain_name(persona)),
            summary: format!("From {there}: {}.", self.called),
            payload: self.payload(&self.text(persona)),
            ..self.neutral(persona)
        }
    }

    fn payload(&self, content: &str) -> Map<String, Value> {
        let mut payload = Map::new();
        payload.insert("content".to_owned(), json!(content));
        payload.insert(approval::CHANGE.to_owned(), self.named.clone());
        payload
    }
}

/// Puts the card into the agent's chat. That it could not be made undoes nothing of what the turn
/// did, and is said in the Host's log.
pub(super) async fn show(agent: &Member, note: &Note<'_>) {
    if let Err(why) = made(agent, note).await {
        eprintln!(
            "clarp-host: a note about a change in {} is not shown: {why}",
            note.org_id
        );
    }
}

async fn made(agent: &Member, note: &Note<'_>) -> Result<(), String> {
    let persona = &agent.record.persona;
    let card = Card {
        owners: note.owners(persona),
        neutral: note.neutral(persona),
        by: Author::Agent(persona.clone()),
        once: String::new(),
    };
    card.put(agent).await
}
