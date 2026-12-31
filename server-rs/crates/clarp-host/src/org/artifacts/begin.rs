//! The first time an artifact is shared.
//!
//! An answer can be lost on its way, and the Host can be stopped before one comes. So what is
//! sent, and what this member had there before, is written down first. Whatever says the same
//! there afterwards and was not there before is this one: it is found again, and not made twice.

use std::collections::HashSet;

use clarp_org::{Begun, First, LinkState as State, OrgLink, sha256_hex};
use serde_json::{Map, Value, json};

use super::outgoing::Outgoing;
use super::routes::for_whom;
use super::settle::{Now, Step, There, Work, named_as_agent};
use crate::org::server::OrgRefusal;

impl Work {
    /// Has the organization make it, or finds what it made of an earlier try.
    pub(super) fn begin(&self, now: &Now, begun: &Begun) -> Result<Step, OrgRefusal> {
        match &begun.sent {
            None if begun.ends => {
                self.keep(None)?;
                Ok(Step::Again)
            }
            None => self
                .first(now, begun)
                .inspect_err(|why| self.never_shared(why)),
            Some(sent) => {
                let there = match begun.ends {
                    true => self.reaches(&now.link.org_id)?,
                    false => self.there(&now.link.org_id)?,
                };
                match self.found(&there, begun, sent)? {
                    Some(made) => {
                        // Somebody may have changed it before this computer knew of it.
                        self.app.org.desk().hears(&self.artifact_id, super::ANY);
                        self.made(now, &there, &now.link, &made, sent.number)
                    }
                    // It never got there.
                    None => {
                        let begun = Begun {
                            sent: None,
                            ..begun.clone()
                        };
                        let state = State::Beginning(begun);
                        let link = OrgLink {
                            state,
                            ..now.link.clone()
                        };
                        self.keep(Some(&link))?;
                        Ok(Step::Again)
                    }
                }
            }
        }
    }

    /// What was refused for good is not shared, and does not say that it were on its way.
    fn never_shared(&self, why: &OrgRefusal) {
        if !why.passing()
            && let Err(why) = self.keep(None)
        {
            eprintln!("clarp-host: a link that came to nothing could not be taken away: {why}");
        }
    }

    fn first(&self, now: &Now, begun: &Begun) -> Result<Step, OrgRefusal> {
        let there = self.there(&now.link.org_id)?;
        if !there.card.refs && needs_refs(&begun.asked) {
            return Err(OrgRefusal::outdated());
        }
        let mut asked = begun.asked.clone();
        for_whom(&there.server, &mut asked)?;
        let begun = Begun {
            asked,
            ..begun.clone()
        };
        let way = self.way(now, &there, &begun.asked["scope"]);
        let link = self.bring(now, &way)?;
        let (_, whole) = self.shown(now, &link)?;
        let out = Outgoing::of(&whole, &link, self.scrub(now, &there), None);
        let mut fields = out.whole(there.card);
        way.fits(&fields)?;
        way.as_file(&mut fields)?;
        let sent = First {
            number: now.number,
            title: text(&fields, "title").to_owned(),
            sha256: sha256_hex(text(&fields, "content").as_bytes()),
            media_id: fields
                .get("media_id")
                .and_then(Value::as_str)
                .map(str::to_owned),
            known: self.mine(&there, &begun)?.into_iter().collect(),
        };
        // From here on it may be there, whatever happens to this computer.
        let begun = Begun {
            sent: Some(sent),
            ..begun
        };
        let link = OrgLink {
            state: State::Beginning(begun.clone()),
            taken_out: out.taken_out,
            ..link
        };
        self.keep(Some(&link))?;
        fields.extend(self.asked(now, &there, &begun));
        let made = there.server.post("/v1/artifacts", &Value::Object(fields))?;
        self.made(now, &there, &link, &made, now.number)
    }

    /// Who is to read it, and who made it: an agent that works for the organization is known
    /// there by its name.
    fn asked(&self, now: &Now, there: &There, begun: &Begun) -> Map<String, Value> {
        let mut fields = begun.asked.clone();
        let record = &self.holder.record;
        if record.org_id.is_some() {
            fields.insert("source_agent".to_owned(), json!(record.persona));
        }
        if there.card.refs {
            fields.extend(named_as_agent(&now.author()));
        }
        fields
    }

    /// The organization has made it, as `made` says. `sent`: the link as it was written down before
    /// it went, with the files it brought. `number`: the revision here that it says.
    fn made(
        &self,
        now: &Now,
        there: &There,
        sent: &OrgLink,
        made: &Value,
        number: u64,
    ) -> Result<Step, OrgRefusal> {
        let named = made["id"].as_str().and_then(clarp_org::artifact_id);
        let (Some(org_artifact_id), Some(revision)) = (named, made["revision"].as_u64()) else {
            return Err(OrgRefusal::unreadable(there.server.base()));
        };
        let link = OrgLink {
            org_artifact_id,
            sharing_revision: made["sharing"]["sharing_revision"].as_u64().unwrap_or(1),
            ..sent.clone()
        };
        let author = now
            .row(number)
            .map(|row| row.author.clone())
            .unwrap_or_default();
        let by = self.by_me(there, &link, revision, &author);
        self.accepted(number, by, &link, link.taken_out.clone())?;
        there.org.shelf.is_at(&link.org_artifact_id, made);
        let ends = matches!(&sent.state, State::Beginning(begun) if begun.ends);
        if let Some(now) = self.now()?.filter(|_| ends) {
            let link = OrgLink {
                state: State::Stopping { private: false },
                ..now.link
            };
            self.keep(Some(&link))?;
            return Ok(Step::Again);
        }
        Ok(Step::Sent)
    }

    /// The artifacts this member has there, by their ids.
    fn mine(&self, there: &There, begun: &Begun) -> Result<HashSet<String>, OrgRefusal> {
        // What is a room's is told only to whoever asks for that room.
        let scope = text(&begun.asked, "scope");
        let path = match scope.starts_with("room:") {
            true => {
                let mut asked = url::form_urlencoded::Serializer::new(String::new());
                asked.append_pair("scope", scope);
                format!("/v1/artifacts?{}", asked.finish())
            }
            false => "/v1/artifacts".to_owned(),
        };
        let said = there.server.get(&path)?;
        let rows = said["artifacts"].as_array().into_iter().flatten();
        let mine = rows.filter(|row| {
            row["owner_user_id"]
                .as_str()
                .is_some_and(|who| there.is_me(who))
        });
        Ok(mine
            .filter_map(|row| row["id"].as_str().map(str::to_owned))
            .collect())
    }

    /// The one that was made of what was sent, where it got there.
    fn found(
        &self,
        there: &There,
        begun: &Begun,
        sent: &First,
    ) -> Result<Option<Value>, OrgRefusal> {
        let linked: HashSet<String> = super::links(&self.app)
            .into_iter()
            .map(|(_, link)| link.org_artifact_id)
            .collect();
        for id in self.mine(there, begun)? {
            if sent.known.contains(&id) || linked.contains(&id) {
                continue;
            }
            // Whatever somebody has made of it since, this is what it was at first.
            let first = there
                .server
                .get(&format!("/v1/artifacts/{id}/revisions/1"))?;
            let content = first["content"].as_str().unwrap_or_default();
            let title = first["title"].as_str().unwrap_or_default();
            if title.trim() == sent.title.trim()
                && sha256_hex(content.as_bytes()) == sent.sha256
                && first["media_id"].as_str() == sent.media_id.as_deref()
            {
                return Ok(Some(first));
            }
        }
        Ok(None)
    }
}

/// Whether this asks for something only a server knows that keeps who may read an artifact.
fn needs_refs(asked: &Map<String, Value>) -> bool {
    asked.contains_key("members") || asked.contains_key("scope_role")
}

fn text<'a>(fields: &'a Map<String, Value>, name: &str) -> &'a str {
    fields.get(name).and_then(Value::as_str).unwrap_or_default()
}
