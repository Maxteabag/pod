//! The artifacts a message names.
//!
//! In a chat between two people naming one is more than a word: one of the sender's own is opened to
//! the other one by it. The owner may do that with what is theirs. An agent writes with its owner's
//! sign-in, and who reads what of theirs is not for it to say ([`super::sharing`]): what it names is
//! open to the other one already, or nothing is sent.

use serde_json::Value;

use super::meant::Meant;
use crate::bound_privacy::Reader;
use crate::edge::App;
use crate::org::rooms;
use crate::org::routes::beside;
use crate::org::server::{OrgRefusal, Server};
use crate::org::who::Asker;

/// The ids the artifacts have there that somebody names in a message to this room, by whichever of
/// their ids.
pub(in crate::org) async fn in_message(
    app: &App,
    asker: &Asker,
    (org_id, room_id): (&str, &str),
    named: Vec<String>,
) -> Result<Vec<String>, OrgRefusal> {
    let named = named.iter().map(|id| Meant::of(app, org_id, id));
    let named = named.collect::<Result<Vec<_>, _>>()?;
    if let (Reader::Agent { .. }, Some(first)) = (&asker.0, named.first()) {
        let (org, room) = (first.org.clone(), room_id.to_owned());
        if let Some(other) = beside(move || rooms::other_of(&org, &room)).await? {
            for one in &named {
                one.opens(app, asker).await?;
                if !one.is_open_to(app, room_id, &other).await? {
                    return Err(not_shared(one, &other));
                }
            }
        }
    }
    Ok(named.into_iter().map(|one| one.id).collect())
}

impl Meant {
    /// Whether a message to this chat opens nothing of it to the other one: they read it already,
    /// as far as its owner is told, or it is somebody else's, who alone could open it.
    async fn is_open_to(&self, app: &App, room_id: &str, other: &str) -> Result<bool, OrgRefusal> {
        let there = self.read(app, "").await?;
        let is = |who: &Value, id: &str| who["user_id"] == id;
        if there["owner_user_id"] != self.org.joined().user_id.as_str()
            || there["members"]
                .as_array()
                .is_some_and(|all| all.iter().any(|who| is(who, other)))
        {
            return Ok(true);
        }
        let scope = there["scope"].as_str().unwrap_or_default();
        match scope.split_once(':') {
            Some(("room", room)) => Ok(room == room_id),
            Some(("group", group)) => {
                let (org, other, group) = (self.org.clone(), other.to_owned(), group.to_owned());
                beside(move || is_in(&org.server(), &other, &group)).await
            }
            _ => Ok(scope == "org"),
        }
    }
}

/// Whether somebody there is in this group, as far as this member is told. Blocks.
fn is_in(server: &Server, user_id: &str, group: &str) -> Result<bool, OrgRefusal> {
    match server.member(user_id) {
        Err(why) if matches!(why.status, 403 | 404) => Ok(false),
        member => {
            let member = member?;
            let mut groups = member["groups"].as_array().into_iter().flatten();
            Ok(groups.any(|slug| slug == group))
        }
    }
}

fn not_shared(one: &Meant, other: &str) -> OrgRefusal {
    let (id, org_id) = (&one.id, one.org.org_id());
    let why = format!(
        "{other} cannot read the artifact {id} there, and naming it in this chat would open it to \
         them. Who reads it is for the owner to say. Ask them with: pod-admin org artifact sharing \
         {id} --org {org_id} --with {other}:view, and send this again once they agreed. Nothing was \
         sent."
    );
    OrgRefusal::new(409, "artifact_not_shared", why)
}
