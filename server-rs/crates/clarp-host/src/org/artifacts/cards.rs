//! What an agent wants changed about who can read an artifact, as its owner is asked for it.
//!
//! More readers are shown the work, and fewer have it taken from them: either is for the owner to
//! say. Where an agent's turn does not come from them, they are asked. The card says which artifact
//! it is about and who can read it afterwards, everybody by role, by name and by what tells them
//! apart from others of that name. Names and addresses are for the owner alone ([`says`]), and the
//! agent is told the answer with the ids.

use clarp_kernel::artifacts::decisions::{Ask, ForAgent};
use clarp_org::{OrgLink, plain_name};
use serde_json::{Value, json};

use super::settle::Asking;
use super::{Shared, sharing, unshare};
use crate::bound_privacy::Change;
use crate::edge::App;
use crate::org::ask::{WAITS, asked, asks};
use crate::org::says::{self, People, Readers, named};
use crate::org::server::OrgRefusal;
use crate::org::who::Asker;

/// What the asked change is about.
pub(super) struct About<'a> {
    pub org_id: &'a str,
    pub org_artifact_id: &'a str,
    /// What the owner knows it by.
    pub title: &'a str,
    /// What it is on this computer, where it is one of this computer's.
    pub here: Option<&'a Shared>,
}

/// Asks for an artifact to be shared no more.
pub(super) async fn ask_end(
    app: &App,
    asker: &Asker,
    shared: &Shared,
    link: &OrgLink,
) -> Result<Value, OrgRefusal> {
    let artifact = &shared.artifact;
    let (id, org) = (&artifact.artifact_id, &link.org_id);
    let persona = asks(app, asker);
    let told = ForAgent {
        question: format!(
            "{persona} asks that the artifact {id} is shared with the organization {org} no more."
        ),
        ..ForAgent::default()
    };
    let called = app.org.called(org);
    let card = Ask {
        by_host: true,
        ..says::ends_sharing(&persona, &shared.title(), called.as_deref()).ask(told)
    };
    ends(app, asker, shared, link, (card, false)).await
}

/// Asks its owner to do without what others made of an artifact that cannot be had: nobody else
/// can read it any more, and it is not removed there before that is here.
pub(super) async fn ask_without(
    app: &App,
    asker: &Asker,
    shared: &Shared,
    link: &OrgLink,
) -> Result<Value, OrgRefusal> {
    let artifact = &shared.artifact;
    let (id, org) = (&artifact.artifact_id, &link.org_id);
    let persona = asks(app, asker);
    let told = ForAgent {
        question: format!(
            "{persona} asks that what the organization {org} still has of the artifact {id} is \
             removed there now."
        ),
        ..ForAgent::default()
    };
    let called = app.org.called(org);
    let card = Ask {
        by_host: true,
        ..says::does_without(&persona, &shared.title(), called.as_deref()).ask(told)
    };
    ends(app, asker, shared, link, (card, true)).await
}

/// Asks for an artifact of the owner's that is not on this computer to be removed there.
pub(super) async fn ask_removal(
    app: &App,
    asker: &Asker,
    org: &str,
    id: &str,
    title: &str,
) -> Result<Value, OrgRefusal> {
    let persona = asks(app, asker);
    let told = ForAgent {
        question: format!(
            "{persona} asks that the artifact {id} is removed from the organization {org}."
        ),
        ..ForAgent::default()
    };
    let called = app.org.called(org);
    let card = Ask {
        by_host: true,
        ..says::removes(&persona, title, called.as_deref()).ask(told)
    };
    let change = Change::Removal {
        org_id: org.to_owned(),
        artifact_id: id.to_owned(),
        title: title.to_owned(),
    };
    let agent = asker.agent(app);
    let of = agent.as_ref().map(|agent| &agent.record);
    let of = of.ok_or_else(|| OrgRefusal::new(403, "owner_only", "Only the owner does this."))?;
    let asked = asked(app, asker, of, change, card).await?;
    Ok(json!({
        "ok": true,
        "org_id": org,
        "org_artifact_id": id,
        "removed": false,
        "asked": asked,
        "note": WAITS,
    }))
}

async fn ends(
    app: &App,
    asker: &Asker,
    shared: &Shared,
    link: &OrgLink,
    (card, without): (Ask, bool),
) -> Result<Value, OrgRefusal> {
    let id = &shared.artifact.artifact_id;
    let change = Change::Unshare {
        artifact_id: id.clone(),
        without,
    };
    let asked = asked(app, asker, &shared.member.record, change, card).await?;
    Ok(json!({
        "ok": true,
        "artifact_id": id,
        "org_sync": link.told(),
        "asked": asked,
        "note": WAITS,
    }))
}

/// Asks for these to read an artifact, and no others. `people`: everybody in either of the two.
pub(super) async fn ask_sharing_of(
    app: &App,
    asker: &Asker,
    about: &About<'_>,
    now: &Value,
    next: &Value,
    people: &People,
) -> Result<Value, OrgRefusal> {
    let (org, id) = (about.org_id, about.org_artifact_id);
    let persona = asks(app, asker);
    let told = ForAgent {
        question: format!(
            "{persona} asks that the artifact {id} of the organization {org} is for: {}.",
            readers(org, next)
        ),
        ..ForAgent::default()
    };
    let called = app.org.called(org);
    let of = |sharing| Readers { sharing, people };
    let (now, then) = (of(now), of(next));
    let called = called.as_deref();
    let words = says::changes_readers(&persona, about.title, called, (&now, &then));
    let by_name = says::changes_readers_by_name(&persona, about.title, called, (&now, &then));
    let card = Ask {
        by_host: true,
        by_name: Some(by_name),
        ..words.ask(told)
    };
    let change = Change::Sharing {
        org_id: org.to_owned(),
        artifact_id: id.to_owned(),
        sharing: next.clone(),
        title: Some(about.title.to_owned()),
    };
    let agent = asker.agent(app);
    let of = about.here.map(|shared| &shared.member.record);
    let of = of.or(agent.as_ref().map(|agent| &agent.record));
    let of = of.ok_or_else(|| OrgRefusal::new(403, "owner_only", "Only the owner does this."))?;
    let asked = asked(app, asker, of, change, card).await?;
    Ok(json!({
        "ok": true,
        "org_id": org,
        "org_artifact_id": id,
        "changed": false,
        "asked": asked,
        "note": WAITS,
    }))
}

fn may(role: &str) -> &'static str {
    if role == "edit" {
        "reads and changes it"
    } else {
        "reads it"
    }
}

/// Who can read it, by the ids their server gave them: as an agent names them.
pub(super) fn readers(org: &str, sharing: &Value) -> String {
    let scope = sharing["scope"].as_str().unwrap_or_default();
    let role = may(sharing["scope_role"].as_str().unwrap_or_default());
    let mut all: Vec<String> = match scope.strip_prefix("group:") {
        Some(group) => vec![format!(
            "everybody in the group {} ({role})",
            plain_name(group)
        )],
        None if scope == "org" => vec![format!("everybody in {org} ({role})")],
        None => Vec::new(),
    };
    all.extend(named(sharing).map(|(user_id, role)| format!("{user_id} ({})", may(role))));
    if all.is_empty() {
        return "its owner alone".to_owned();
    }
    all.join(", ")
}

/// What an artifact of this computer's is called.
pub(in crate::org) fn called(app: &App, artifact_id: &str) -> Option<String> {
    Shared::find(app, artifact_id).map(|shared| shared.title())
}

/// What an artifact of an organization's is called, where it is one of this computer's.
pub(in crate::org) fn called_there(app: &App, org_id: &str, artifact_id: &str) -> Option<String> {
    Shared::of_org(app, org_id, artifact_id).map(|shared| shared.title())
}

/// Has these read the artifact, and no others, as the owner said yes to.
pub(in crate::org) async fn shares(
    app: &App,
    org_id: &str,
    artifact_id: &str,
    sharing: &Value,
) -> Result<(), OrgRefusal> {
    let written = sharing::written(app, org_id, artifact_id, sharing.clone()).await;
    written.map(|_| ())
}

/// Shares an artifact of this computer no more, as the owner said yes to. `without`: they said
/// that they do without what cannot be had of it.
pub(in crate::org) async fn ended(
    app: &App,
    artifact_id: &str,
    without: bool,
) -> Result<(), OrgRefusal> {
    let one = app.org.desk().one(artifact_id).lock_owned().await;
    let shared = Shared::find(app, artifact_id).ok_or_else(super::no_such_artifact)?;
    let Some(link) = shared.link() else {
        return Ok(());
    };
    let asking = match without {
        // They were asked about what is left of one that is closed, and about no other.
        true if !link.is_closed() => {
            let why = "It was shared again since.";
            return Err(OrgRefusal::new(409, "shared_again", why));
        }
        true => Asking::Without,
        false => Asking::Leaving,
    };
    // Nobody reads the answer to a yes. What is left to be done is told at once.
    unshare::ended_by_a_yes(app, &shared, &link, asking, one).await
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn the_agent_hears_of_everybody_by_id_and_role() {
        let of = |scope: &str, members: &[(&str, &str)]| {
            let members = members
                .iter()
                .map(|(user_id, role)| json!({ "user_id": user_id, "role": role }));
            let members: Vec<Value> = members.collect();
            readers(
                "org-alpha",
                &json!({
                    "scope": scope, "scope_role": "view", "owner_user_id": "usr-alice",
                    "members": members,
                }),
            )
        };
        assert_eq!(of("private", &[]), "its owner alone");
        assert_eq!(of("private", &[("usr-alice", "owner")]), "its owner alone");
        assert_eq!(
            of("org", &[("usr-bob", "edit")]),
            "everybody in org-alpha (reads it), usr-bob (reads and changes it)"
        );
        assert_eq!(
            of("group:ops", &[]),
            "everybody in the group ops (reads it)"
        );
    }
}
