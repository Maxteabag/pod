//! What changed in one of an organization's artifacts since an agent saw it last.
//!
//! The agent follows it, and is told what others wrote in it: who may read what is decided here
//! as it is everywhere ([`Reads`]), before anything of it is asked for.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use clarp_kernel::artifacts::history::InOrg;
use clarp_org::Said;
use clarp_org::follow::{Placed, To};
use serde_json::Value;

use super::access::{Place, Reads, listed, query};
use super::incoming::{Revision, Source};
use super::meant::Meant;
use super::media::Files;
use crate::edge::App;
use crate::org::members::Membership;
use crate::org::rooms;
use crate::org::routes::beside;
use crate::org::server::OrgRefusal;
use crate::org::who::Asker;

/// So many pages are read of who made which revision, a hundred to a page. Whose words stand in an
/// artifact that has more is not known any more.
const PAGES_MOST: usize = 10;

/// What is new in an artifact.
pub(in crate::org) struct Changed {
    /// As its server answers with it now.
    pub there: Value,
    pub revision: u64,
    /// What stands in it, in words, and what stood in it before.
    pub words: String,
    pub before: Option<String>,
    /// Who made which revision since, the oldest first.
    pub made: Vec<Made>,
    /// Everybody who ever wrote in it, by their ids there. `None`: more than anybody reads
    /// through.
    pub writers: Option<BTreeSet<String>>,
}

pub(in crate::org) struct Made {
    pub by: InOrg,
    pub restored_from: Option<u64>,
}

fn inside(agent_id: &str) -> Reads {
    Reads::Inside {
        agent_id: agent_id.to_owned(),
    }
}

/// An artifact as its server answers with it, by either of its ids. `None`: this agent may not read
/// it, or it is not there.
pub(in crate::org) async fn open_to(
    app: &App,
    org: &Arc<Membership>,
    agent_id: &str,
    id: &str,
) -> Result<Option<Value>, OrgRefusal> {
    let meant = match Meant::of(app, &org.org_id(), id) {
        Err(why) if why.no_access() => return Ok(None),
        meant => meant?,
    };
    if !inside(agent_id).opens(app, org, &meant.id).await? {
        return Ok(None);
    }
    match meant.read(app, "").await {
        Err(why) if why.no_access() => Ok(None),
        read => read.map(Some),
    }
}

/// The id there of the artifact that whoever asks names. One that is not for them is refused, but
/// where they were let in before (`known`): it may be gone since.
pub(in crate::org) async fn meant(
    app: &App,
    asker: &Asker,
    org_id: &str,
    id: &str,
    known: bool,
) -> Result<String, OrgRefusal> {
    let meant = Meant::of(app, org_id, id)?;
    if !known {
        meant.opens(app, asker).await?;
        meant.read(app, "").await?;
    }
    Ok(meant.id)
}

/// Whether an artifact is open to somebody, and among what they named, where they named a chat or
/// a scope. `group` is the group whose chat that is.
pub(in crate::org) async fn is_among(
    app: &App,
    org: &Arc<Membership>,
    reads: &Reads,
    id: &str,
    named: Option<(&To, Option<&str>)>,
) -> Result<bool, OrgRefusal> {
    if !reads.opens(app, org, id).await? {
        return Ok(false);
    }
    let Some((to, group)) = named else {
        return Ok(true);
    };
    match Meant::of(app, &org.org_id(), id)?.read(app, "").await {
        Err(why) if why.no_access() => Ok(false),
        there => Ok(Place::of(&there?).is_some_and(|place| place.is_among(id, to, group))),
    }
}

/// What stands in an artifact as its server answered with it, in words. A text that is so long
/// that it lies in a file is read from there.
pub(in crate::org) async fn in_words(
    app: &App,
    org: &Arc<Membership>,
    id: &str,
    there: &Value,
) -> Result<String, OrgRefusal> {
    let files = Files::of(&app.org, &org.org_id())?;
    let (org, id, there) = (org.clone(), id.to_owned(), there.clone());
    beside(move || {
        let server = org.server();
        let source = Source {
            server: &server,
            files: &files,
            artifact_id: &id,
        };
        Ok(source
            .read(&there, &Said::default(), &HashMap::new())?
            .in_words())
    })
    .await
}

/// The artifacts there are now among what an agent follows, each with the revision it has.
/// `listed` is everything outside of the chats. What belongs to a chat is on that one's list.
pub(in crate::org) async fn under(
    app: &App,
    org: &Arc<Membership>,
    agent_id: &str,
    to: &To,
    listed: &Value,
) -> Result<Vec<(String, u64)>, OrgRefusal> {
    let (mut group, mut here) = (None, Value::Null);
    if let To::Room(room_id) = to {
        let seat = rooms::seat_in(app, &org.org_id(), room_id, agent_id).await?;
        group = seat.and_then(|seat| seat.group_slug);
        let scope = format!("room:{room_id}");
        here = inside(agent_id)
            .list(app, org, Some(&scope), &query(&scope))
            .await?;
    }
    let rows = [listed, &here]
        .into_iter()
        .filter_map(|list| list["artifacts"].as_array());
    let is_followed = |row: &Value| {
        let id = row["id"].as_str()?;
        let placed = Placed {
            id,
            scope: row["scope"].as_str().unwrap_or_default(),
            from_room: row["source_room_id"].as_str(),
        };
        let followed = to.has(&placed, group.as_deref());
        Some((id.to_owned(), row["revision"].as_u64()?)).filter(|_| followed)
    };
    Ok(rows.flatten().filter_map(is_followed).collect())
}

/// Everything outside of the chats that this member finds there.
pub(in crate::org) async fn outside(org: &Arc<Membership>) -> Result<Value, OrgRefusal> {
    listed(org, "/v1/artifacts".to_owned()).await
}

/// What an agent writes in an artifact is told under this name there, and known by it again.
pub(in crate::org) fn told_as(persona: &str) -> String {
    let by = clarp_kernel::artifacts::history::Author::Agent(persona.to_owned());
    let named = super::settle::named_as_agent(&by);
    named
        .and_then(|(_, name)| name.as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// What is new in an artifact that was [`open_to`] an agent, which saw it at revision `seen` last.
/// Zero: it never did.
pub(in crate::org) async fn since(
    app: &App,
    org: &Arc<Membership>,
    id: &str,
    there: Value,
    seen: u64,
) -> Result<Changed, OrgRefusal> {
    let files = Files::of(&app.org, &org.org_id())?;
    let (org, id) = (org.clone(), id.to_owned());
    beside(move || {
        let server = org.server();
        let source = Source {
            server: &server,
            files: &files,
            artifact_id: &id,
        };
        read(&source, there, seen)
    })
    .await
}

fn read(source: &Source<'_>, there: Value, seen: u64) -> Result<Changed, OrgRefusal> {
    let (rows, whole) = source.pages(PAGES_MOST)?;
    let numbered = rows
        .iter()
        .map(|(number, row)| (*number, row.clone()))
        .collect();
    let words = |there: &Value| -> Result<(String, Revision), OrgRefusal> {
        let read = source.read(there, &Said::default(), &numbered)?;
        Ok((read.in_words(), read))
    };
    let (now, last) = words(&there)?;
    let revision = last.by.revision;
    let before = match seen {
        0 => None,
        seen if seen >= revision => None,
        seen => match source.earlier(seen) {
            Ok(before) => Some(words(&before)?.0),
            Err(why) if why.passing() => return Err(why),
            // It was not kept there.
            Err(_) => None,
        },
    };
    let text = |row: &Value, name: &str| row[name].as_str().unwrap_or_default().to_owned();
    let since = rows
        .range(seen + 1..)
        .filter(|(number, _)| **number < revision);
    let mut made: Vec<Made> = since
        .map(|(number, row)| Made {
            by: InOrg {
                artifact_id: last.by.artifact_id.clone(),
                revision: *number,
                user_id: text(row, "updated_by"),
                name: text(row, "updated_by_name"),
                agent: text(row, "updated_by_agent"),
            },
            restored_from: row["restored_from"].as_u64(),
        })
        .collect();
    let mut writers: BTreeSet<String> = rows.values().map(|row| text(row, "updated_by")).collect();
    writers.extend([text(&there, "owner_user_id"), last.by.user_id.clone()]);
    // One that is not named is not a member either.
    let writers = (whole && !writers.contains("")).then_some(writers);
    made.push(Made {
        by: last.by,
        restored_from: last.restored_from,
    });
    // Whose agent made an artifact is told apart from who changed it, and by older servers alone.
    if let Some(first) = made.first_mut().filter(|first| first.by.revision == 1)
        && first.by.agent.is_empty()
    {
        first.by.agent = text(&there, "source_agent");
    }
    Ok(Changed {
        there,
        revision,
        words: now,
        before,
        made,
        writers,
    })
}
