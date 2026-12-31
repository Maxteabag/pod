//! What a turn about a change wrote, as the agent's owner is shown it: on a card in the agent's
//! chat.
//!
//! The turn read what others wrote, so what it made of that is told to no agent, and not to its
//! own conversation either. The card has two sides like any artifact that others had a part in
//! ([`clarp_kernel::artifacts::shared`]): the owner reads what was written, and the agent reads
//! that there is such a card, and what it is about by its ids alone.

use clarp_kernel::artifacts::New;
use clarp_kernel::artifacts::history::Author;
use clarp_kernel::artifacts::shared::{Arrival, Linked, Says};
use clarp_org::{RoomAction, plain_name, quoted};
use serde_json::{Map, Value, json};

use crate::agent::Unavailable;
use crate::fleet::Member;
use crate::library::Want;
use crate::org::rooms::approval;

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
    /// What it was about, for the apps: ids alone.
    pub named: &'a Value,
    /// The same in the Host's words.
    pub what: &'a str,
    /// Who made it ([`clarp_org::made_by`]).
    pub who: &'a str,
    pub said: Option<Said>,
    /// What went out in the turn, each with its artifact's id.
    pub done: &'a [(String, RoomAction)],
}

impl Note<'_> {
    /// What the owner reads.
    fn text(&self, persona: &str) -> String {
        let mut parts = vec![format!(
            "*From the organization {}. {} read {}, by {}.*",
            self.org_id,
            plain_name(persona),
            self.what,
            self.who
        )];
        match &self.said {
            Some(Said::ToTheOwner(reply)) => parts.push(reply.trim().to_owned()),
            Some(Said::InARoom {
                room,
                reply,
                failed,
            }) => {
                let room = plain_name(room);
                parts.push(match failed {
                    None => format!("It said in the room \"{room}\":"),
                    Some(why) => format!("It could not say this in the room \"{room}\" ({why}):"),
                });
                parts.push(quoted(reply.trim()));
            }
            None => {}
        }
        for (id, done) in self.done {
            match done {
                RoomAction::Publish { title, content } => {
                    parts.push(format!("It published {id}, \"{}\":", plain_name(title)));
                    parts.push(quoted(content.trim()));
                }
                RoomAction::Change { was, now, .. } => {
                    parts.push(format!("It changed {id}. There stood:"));
                    parts.push(quoted(was));
                    parts.push("Now there stands:".to_owned());
                    parts.push(quoted(now));
                }
                RoomAction::ListFiles
                | RoomAction::ReadFile { .. }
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
    let by = Author::Agent(persona.clone());
    let neutral = note.neutral(persona);
    let new = New {
        kind: neutral.kind.clone(),
        title: neutral.title.clone(),
        summary: neutral.summary.clone(),
        status: "ready".to_owned(),
        payload: Some(Value::Object(neutral.payload.clone())),
        ..New::default()
    };
    let card = Want::Create {
        new,
        by: by.clone(),
        taken_elsewhere: false,
        live_elsewhere: false,
    };
    let asked = |why: Unavailable| why.0;
    let made = agent.agent.artifact(card).await.map_err(asked)?;
    let made = made.map_err(|why| why.message)?;
    let artifact_id = made.artifact["artifact_id"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let theirs = Arrival {
        says: Says {
            payload: note.payload(&note.text(persona)),
            ..neutral
        },
        org: None,
        others: true,
        author: by,
        made_at: None,
        restored_from: None,
    };
    let linked = Linked {
        arrivals: vec![theirs],
        ..Linked::default()
    };
    let shows = Want::Linked {
        artifact_id,
        linked: Box::new(linked),
        texts: Vec::new(),
    };
    let shown = agent.agent.artifact(shows).await.map_err(asked)?;
    shown.map(|_| ()).map_err(|why| why.message)
}
