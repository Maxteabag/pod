//! What somebody sent the owner by a link, and an agent would share with an organization.
//!
//! It is somebody else's, and what an agent reads can tell it to hand that on. So it does that by
//! itself only where it could make a link as well: in a turn in which its owner wrote to it, and
//! while that turn runs. Everywhere else it asks them on a card, which says who would read it there
//! and from whom it came. What the agents of this computer made is shared as before.

use clarp_kernel::artifacts::decisions::{Ask, ForAgent};
use clarp_org::{LinkState as State, OrgLink};
use serde_json::{Map, Value, json};

use super::{Readers, Wish, refuses, shared_by};
use crate::bound_privacy::{Change, asked_no_more};
use crate::client_control::nameless;
use crate::edge::App;
use crate::fleet::Member;
use crate::org::artifacts::routes::for_whom;
use crate::org::artifacts::{Shared, cards, no_such_artifact, sharing};
use crate::org::ask::{WAITS, asked_by};
use crate::org::members::Membership;
use crate::org::routes::beside;
use crate::org::says;
use crate::org::server::{OrgRefusal, Server};

/// What the agent is told of why this is a card.
const WHY: &str = "This came to your owner by a link from somebody else. You hand it on without \
                   asking only in a turn in which your owner wrote to you, and while it runs.";

/// Whether this wish has somebody read there what came by a link, whom nobody had said that of yet.
pub(super) fn is_so(shared: &Shared, wish: &Wish) -> bool {
    let link = shared.link();
    let link = link.filter(|link| link.org_id == wish.org_id && link.is_shared());
    let is_decided = link.is_some_and(|link| match &link.state {
        // Until something went out, for whom it is can be said anew.
        State::Beginning(begun) => !wish.readers.said || begun.asked == wish.readers.fields,
        _ => true,
    });
    shared.artifact.from_outside.is_some() && !is_decided
}

/// Asks its owner whether it may be shared so.
pub(super) async fn asks(
    app: &App,
    agent: &Member,
    shared: &Shared,
    org: &Membership,
    wish: Wish,
) -> Result<Value, OrgRefusal> {
    let server = org.server();
    let (readers, people) = beside(move || {
        let readers = in_full(&server, wish.readers.fields)?;
        let people = sharing::people(&Value::Null, &readers);
        Ok((readers, sharing::known(&server, people)?))
    })
    .await?;
    let (id, org_id) = (&shared.artifact.artifact_id, &wish.org_id);
    let persona = nameless().unwrap_or(&agent.record.persona);
    let title = shared.title();
    let told = ForAgent {
        question: format!(
            "{persona} asks to share the artifact {id} with the organization {org_id}, for: {}.",
            cards::readers(org_id, &readers)
        ),
        ..ForAgent::default()
    };
    let (called, from) = (app.org.called(org_id), &shared.artifact.from_outside);
    let words = says::HandedOn {
        asker: persona,
        artifact: &title,
        from: from.as_ref().map_or("", |from| from.name.as_str()),
        org: called.as_deref(),
        readers: says::Readers {
            sharing: &readers,
            people: &people,
        },
    };
    let card = Ask {
        by_host: true,
        by_name: Some(words.by_name()),
        ..words.card().ask(told)
    };
    let change = Change::Share {
        org_id: org_id.clone(),
        artifact_id: id.clone(),
        auto_push: wish.auto_push,
        readers,
        title,
    };
    let asked = asked_by(app, agent, change, card).await?;
    Ok(json!({
        "ok": true,
        "artifact_id": id,
        "org_sync": shared.link().as_ref().map_or(Value::Null, OrgLink::told),
        "asked": asked,
        "note": format!("{WHY} {WAITS} Go on with your other work."),
    }))
}

/// For whom it is by this wish, with what otherwise goes without saying: the yes is to what the
/// card says. Blocks.
fn in_full(server: &Server, mut fields: Map<String, Value>) -> Result<Value, OrgRefusal> {
    let invalid = |why: &str| Err(OrgRefusal::new(400, "invalid_request", why));
    let scope = |fields: &Map<String, Value>| {
        let scope = fields.get("scope").and_then(Value::as_str);
        scope.unwrap_or_default().to_owned()
    };
    if fields.contains_key("source_room_id") || scope(&fields).starts_with("room:") {
        return invalid(
            "Your owner is asked for this by the names of people, for a group or for everybody \
             there, and not for a chat.",
        );
    }
    for_whom(server, &mut fields)?;
    let scope = scope(&fields);
    if !sharing::is_for_some(&scope) {
        return invalid(sharing::SCOPES);
    }
    if scope != "private" {
        // Whoever names no role lets all of them change it.
        let role = fields.entry("scope_role");
        role.or_insert_with(|| json!("edit"));
    }
    Ok(Value::Object(fields))
}

/// It is shared now, or will be. Who asks for that on a card asks no more.
pub(super) async fn is_done(app: &App, artifact_id: &str) {
    let same = |asked: &Change| matches!(asked, Change::Share { artifact_id: id, .. } if id == artifact_id);
    asked_no_more(app, same).await;
}

/// Shares it with those that its owner said yes to on a card.
pub(in crate::org) async fn hands_on(
    app: &App,
    (org_id, artifact_id): (&str, &str),
    auto_push: Option<bool>,
    readers: &Value,
) -> Result<(), OrgRefusal> {
    let one = app.org.desk().one(artifact_id).lock_owned().await;
    let shared = Shared::find(app, artifact_id).ok_or_else(no_such_artifact)?;
    let asked = Wish {
        org_id: org_id.to_owned(),
        auto_push,
        by_owner: false,
        readers: Readers {
            fields: readers.as_object().cloned().unwrap_or_default(),
            said: true,
        },
    };
    // What has come up since, and what an agent is refused for, stood on no card.
    refuses(app, &shared, org_id, false)?;
    let agreed = Wish {
        by_owner: true,
        ..asked
    };
    shared_by(app, &shared, agreed, one).await.map(|_| ())
}
