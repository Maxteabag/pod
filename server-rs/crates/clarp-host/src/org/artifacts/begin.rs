//! The first time an artifact is shared.
//!
//! An answer can be lost on its way, and the Host can be stopped before one comes. So what is
//! sent is written down first, with the name that it has for the organization's server: it makes one
//! of that name and no second. One that takes no names is asked what this member has there. Whatever
//! says the same afterwards and was not there before is this one: it is found again, and not made
//! twice.

use std::collections::HashSet;

use clarp_org::{Begun, First, LinkState as State, OrgLink, sha256_hex};
use serde_json::{Map, Value, json};

use super::access::query;
use super::links;
use super::outgoing::Outgoing;
use super::routes::for_whom;
use super::settle::{Now, Step, There, Work};
use super::signed::{by_agent, name_there};
use crate::edge::App;
use crate::ids;
use crate::org::members::Membership;
use crate::org::server::{OrgRefusal, Server};

const ARTIFACTS: &str = "/v1/artifacts";
/// The field of the name that a computer gives what it sends.
const NAME: &str = "client_artifact_id";

impl Work {
    /// Has the organization make it, or finds what it made of an earlier try.
    pub(super) fn begin(&self, now: &Now, begun: &Begun) -> Result<Step, OrgRefusal> {
        match &begun.sent {
            None if begun.ends => {
                self.keep(now, None)?;
                Ok(Step::Again)
            }
            None => self
                .first(now, begun)
                .inspect_err(|why| self.is_refused(why)),
            Some(sent) => {
                let there = match begun.ends {
                    true => self.reaches(&now.link.org_id)?,
                    false => self.there(&now.link.org_id)?,
                };
                match found(&self.app, &there.org, &there.server, (&begun.asked, sent))? {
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
                        self.keep(now, Some(&link))?;
                        Ok(Step::Again)
                    }
                }
            }
        }
    }

    /// What was refused, and not only for now, got nowhere. It stays as it was wanted.
    fn is_refused(&self, why: &OrgRefusal) {
        if why.passing() {
            return;
        }
        let refused = self.relink(|now| {
            let mut link = now.link.clone();
            if let State::Beginning(begun) = &mut link.state {
                (begun.sent, begun.refused) = (None, true);
            }
            Some(link)
        });
        if let Err(why) = refused {
            eprintln!("clarp-host: that a sharing was refused is not written down: {why}");
        }
    }

    /// It was to be shared, and that was refused to whoever asked for it just now. Nothing of it
    /// stays.
    pub(super) fn is_not_begun(&self) -> Result<(), OrgRefusal> {
        self.relink(|now| Some(now.link.clone()).filter(|link| !link.is_refused()))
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
        let out = Outgoing::of(&whole, &link, there.org.scrub(), None);
        let mut fields = out.whole(there.card);
        way.fits(&fields)?;
        way.as_file(&mut fields)?;
        let sent = First {
            name: there.card.client_artifact_id.then(|| ids::hex(16)),
            number: now.number,
            title: text(&fields, "title").to_owned(),
            sha256: sha256_hex(text(&fields, "content").as_bytes()),
            media_id: fields
                .get("media_id")
                .and_then(Value::as_str)
                .map(str::to_owned),
            known: mine(&there.org, &there.server, &begun.asked)?,
        };
        // From here on it may be there, whatever happens to this computer. Where somebody wrote
        // something else meanwhile, that is what is sent.
        let begun = Begun {
            sent: Some(sent),
            ..begun
        };
        let link = OrgLink {
            state: State::Beginning(begun.clone()),
            taken_out: out.taken_out,
            ..link
        };
        if !self.keep(now, Some(&link))? {
            return Ok(Step::Again);
        }
        fields.extend(self.asked(now, &there, &begun));
        if let Some(name) = begun.sent.and_then(|sent| sent.name) {
            fields.insert(NAME.to_owned(), json!(name));
        }
        let made = there.server.post(ARTIFACTS, &Value::Object(fields))?;
        self.made(now, &there, &link, &made, now.number)
    }

    /// Who is to read it, and who made it, where that is an agent the organization knows.
    fn asked(&self, now: &Now, there: &There, begun: &Begun) -> Map<String, Value> {
        let mut fields = begun.asked.clone();
        let org_id = &now.link.org_id;
        if let Some(name) = name_there(&self.app.org, org_id, &self.holder.record) {
            fields.insert("source_agent".to_owned(), json!(name));
        }
        if there.card.refs {
            fields.extend(by_agent(self.name_there(org_id, &now.author())));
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
        Ok(match &sent.state {
            State::Beginning(begun) if begun.ends => Step::Again,
            _ => Step::Sent,
        })
    }
}

/// The artifacts this member has there, by their ids, the one that was made first at the front.
fn mine(
    org: &Membership,
    server: &Server,
    asked: &Map<String, Value>,
) -> Result<Vec<String>, OrgRefusal> {
    // What is a room's is told only to whoever asks for that room.
    let scope = text(asked, "scope");
    let asked = match scope.starts_with("room:") {
        true => query(scope),
        false => String::new(),
    };
    let (said, me) = (server.artifacts(&asked)?, org.joined().user_id);
    let rows = said["artifacts"].as_array().into_iter().flatten();
    let mine = rows.filter(|row| row["owner_user_id"] == me.as_str());
    let mut mine: Vec<(i64, String)> = mine
        .filter_map(|row| {
            let made_at = row["created_at"].as_i64().unwrap_or_default();
            Some((made_at, row["id"].as_str()?.to_owned()))
        })
        .collect();
    mine.sort();
    Ok(mine.into_iter().map(|(_, id)| id).collect())
}

/// The one of this name, where there is one. Asked for with nothing in it, none is made.
fn named(
    server: &Server,
    asked: &Map<String, Value>,
    title: &str,
    name: &str,
) -> Result<Option<Value>, OrgRefusal> {
    let by_name = json!({ "title": title, "scope": asked["scope"], NAME: name });
    match server.post(ARTIFACTS, &by_name) {
        // It never got there, or somebody has removed it since.
        Err(why) if matches!(why.code.as_str(), "missing_content" | "artifact_not_found") => {
            Ok(None)
        }
        there => there.map(Some),
    }
}

/// The one that was made of what was sent, where it got there. Without a name it is the first that
/// says the same, was not there before, and belongs to no other artifact of this computer. `asked`:
/// who was to read it.
pub(super) fn found(
    app: &App,
    org: &Membership,
    server: &Server,
    (asked, sent): (&Map<String, Value>, &First),
) -> Result<Option<Value>, OrgRefusal> {
    if let Some(name) = &sent.name {
        let Some(now) = named(server, asked, &sent.title, name)? else {
            return Ok(None);
        };
        // Whatever somebody has made of it since, it was sent as its first revision.
        let id = now["id"].as_str().unwrap_or_default();
        return match server.get(&first_of(id)) {
            Err(why) if why.no_access() || why.status == 404 => Ok(Some(now)),
            first => first.map(Some),
        };
    }
    let linked: HashSet<String> = links(app)
        .into_iter()
        .map(|(_, link)| link.org_artifact_id)
        .collect();
    for id in mine(org, server, asked)? {
        if sent.known.contains(&id) || linked.contains(&id) {
            continue;
        }
        // Whatever somebody has made of it since, this is what it was at first.
        let first = match server.get(&first_of(&id)) {
            // It was removed after the list was read, or is older than what is kept of it.
            Err(why) if why.no_access() || why.status == 404 => continue,
            first => first?,
        };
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

/// Where the first revision of an artifact is.
fn first_of(id: &str) -> String {
    format!("{ARTIFACTS}/{id}/revisions/1")
}

/// Whether this asks for something only a server knows that keeps who may read an artifact.
fn needs_refs(asked: &Map<String, Value>) -> bool {
    asked.contains_key("members") || asked.contains_key("scope_role")
}

fn text<'a>(fields: &'a Map<String, Value>, name: &str) -> &'a str {
    fields.get(name).and_then(Value::as_str).unwrap_or_default()
}
