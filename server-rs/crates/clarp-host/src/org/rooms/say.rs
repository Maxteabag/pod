//! Saying something in a room, as somebody asks this computer to.

use std::sync::Arc;

use clarp_org::scrub_egress;
use serde_json::{Map, Value, json};

use super::{history, turn, two};
use crate::edge::App;
use crate::fleet::Member;
use crate::org::artifacts;
use crate::org::members::Membership;
use crate::org::routes::{beside, text};
use crate::org::server::OrgRefusal;
use crate::org::who::Asker;

/// What is to be said.
pub(super) struct Saying {
    text: String,
    /// Who is to be woken by it beside those its text names.
    mentions: Vec<String>,
    /// What it shows, by the ids that an artifact has there or here.
    shows: Vec<String>,
    /// The message it answers.
    answers: String,
    /// A text that goes there with it, as it is published.
    brings: Option<Map<String, Value>>,
}

fn names(asked: &Map<String, Value>, key: &str) -> Result<Vec<String>, OrgRefusal> {
    match asked.get(key).filter(|given| !given.is_null()) {
        None => Ok(Vec::new()),
        Some(given) => serde_json::from_value(given.clone())
            .map_err(|_| OrgRefusal::new(400, "invalid_request", format!("{key} is a list."))),
    }
}

impl Saying {
    pub(super) fn read(asked: &Map<String, Value>) -> Result<Self, OrgRefusal> {
        let said = text(asked, "text");
        if said.is_empty() {
            return Err(OrgRefusal::new(
                400,
                "text_required",
                "Say what is to be said.",
            ));
        }
        Ok(Self {
            text: said,
            mentions: names(asked, "mentions")?,
            shows: names(asked, "artifacts")?,
            answers: text(asked, "reply_to"),
            brings: None,
        })
    }

    pub(super) fn bringing(self, brings: Option<Map<String, Value>>) -> Self {
        Self { brings, ..self }
    }

    /// Says it in a room: as this agent, or as the owner themselves where none is named. Nothing
    /// goes there before it is clear that all of it may.
    pub(super) async fn said_in(
        self,
        app: &App,
        asker: &Asker,
        (org, room_id): (&Arc<Membership>, &str),
        agent: Option<&Member>,
    ) -> Result<Value, OrgRefusal> {
        let seat = match agent {
            Some(agent) => two::may_put_into(app, org, room_id, &agent.record).await?,
            None => None,
        };
        let name = agent.map(|agent| match &seat {
            Some(seat) => seat.name_of(&agent.record),
            None => &agent.record.persona,
        });
        let org_id = org.org_id();
        let mut shows = artifacts::in_message(app, asker, (&org_id, room_id), self.shows).await?;
        let hops = hops_after(org, room_id, &self.answers, agent.is_some()).await?;
        let clean = scrub_egress(&self.text);
        let mut mentions = turn::mentioned(&clean.scrubbed);
        for named in self.mentions {
            if !mentions.contains(&named) {
                mentions.push(named);
            }
        }
        let mut taken_out = clean.redacted_categories;
        let mut brought = None;
        if let Some(brings) = self.brings {
            let (made, of_it) = artifacts::published(app, org, agent, &brings).await?;
            let unread = || OrgRefusal::unreadable(&org.joined().url);
            let id = made["artifact_id"].as_str().ok_or_else(unread)?.to_owned();
            shows.push(id.clone());
            brought = Some(id);
            for kind in of_it.kinds.into_keys() {
                if !taken_out.contains(&kind) {
                    taken_out.push(kind);
                }
            }
        }
        let mut message = json!({
            "body": clean.scrubbed,
            "from_agent": name,
            "mentions": mentions,
            "artifacts": shows,
            "hop_count": hops,
        });
        if !self.answers.is_empty() {
            message["reply_to"] = json!(self.answers);
        }
        let (server, path) = (org.server(), format!("/v1/rooms/{room_id}/messages"));
        let sent = beside(move || server.post(&path, &message)).await;
        let sent = sent.map_err(|why| match &brought {
            Some(id) => without_its_message(why, id),
            None => why,
        })?;
        Ok(told(&org_id, &sent, &taken_out))
    }
}

/// How far what is said next is from a person's word, which begins anew. An agent's is one more
/// after the one it answers, so that two agents that write to each other come to an end this way
/// too.
async fn hops_after(
    org: &Membership,
    room_id: &str,
    answers: &str,
    by_agent: bool,
) -> Result<u64, OrgRefusal> {
    if answers.is_empty() {
        return Ok(u64::from(by_agent));
    }
    let (server, room, id) = (org.server(), room_id.to_owned(), answers.to_owned());
    let found = beside(move || history::find(&server, &room, &id)).await?;
    let before = found["hop_count"].as_u64().unwrap_or(0);
    Ok(if by_agent { before + 1 } else { 0 })
}

/// What went there with a message stays, where the message did not get there.
fn without_its_message(why: OrgRefusal, artifact_id: &str) -> OrgRefusal {
    let message = format!(
        "{} The text that goes with it is there already, as the artifact {artifact_id}: name that \
         when you send the message again.",
        why.message
    );
    OrgRefusal { message, ..why }.with("artifact_id", artifact_id)
}

fn told(org_id: &str, sent: &Value, taken_out: &[String]) -> Value {
    json!({
        "ok": true,
        "org_id": org_id,
        "message": {
            "id": sent["id"],
            "seq": sent["seq"],
            "room_id": sent["room_id"],
            "from_agent": sent["from_agent"],
            "body": sent["body"],
            "mentions": sent["mentions"],
            "reply_to": sent["reply_to"],
            "hop_count": sent["hop_count"],
            "artifacts": sent["artifacts"],
        },
        "taken_out": taken_out,
    })
}
