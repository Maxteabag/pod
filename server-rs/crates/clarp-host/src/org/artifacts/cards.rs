//! What an agent wants changed about who can read an artifact, as its owner is asked for it.
//!
//! More readers are shown the work, and fewer have it taken from them: either is for the owner in
//! person. The card says who can read the artifact afterwards, everybody by role and by name.
//! Those names were chosen by others. They stand beside the question, where the owner alone reads
//! them, and the agent is told the answer without them.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use clarp_kernel::artifacts::decisions::Ask;
use clarp_org::{OrgLink, plain_name};
use serde_json::{Value, json};

use super::settle::Asking;
use super::{Shared, sharing, unshare};
use crate::bound_privacy::Change;
use crate::edge::App;
use crate::org::ask::{WAITS, asked, asks};
use crate::org::server::OrgRefusal;
use crate::org::who::Asker;

/// What the asked change is about.
pub(super) struct About<'a> {
    pub org_id: &'a str,
    pub org_artifact_id: &'a str,
    /// What it is called on this computer, where it is one of this computer's.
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
    let card = Ask {
        title: format!("Stop sharing \"{}\"?", plain_name(&artifact.title)),
        question: json!(format!(
            "{persona} asks that the artifact {id} is shared with the organization {org} no more."
        )),
        context: json!(format!(
            "Everybody else there loses it at once, and what {org} has of it is removed. It stays \
             on this computer with all of its versions. What somebody has read, saved or quoted \
             before that cannot be taken back."
        )),
        yes_label: json!("Stop sharing"),
        no_label: json!("Keep sharing"),
        by_host: true,
        ..Ask::default()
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
    let card = Ask {
        title: format!(
            "Do without what is missing of \"{}\"?",
            plain_name(&artifact.title)
        ),
        question: json!(format!(
            "{persona} asks that what the organization {org} still has of the artifact {id} is \
             removed there now."
        )),
        context: json!(
            "Nobody else can read it there any more. Something that others put into it could not \
             be saved here yet, and that is tried again by itself. Once it is removed there, what \
             is not here by then is gone."
        ),
        yes_label: json!("Remove it"),
        no_label: json!("Keep trying"),
        by_host: true,
        ..Ask::default()
    };
    ends(app, asker, shared, link, (card, true)).await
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

/// Asks for these to read an artifact, and no others. `names`: what the people in either of the
/// two are called there.
pub(super) async fn ask_sharing_of(
    app: &App,
    asker: &Asker,
    about: &About<'_>,
    now: &Value,
    next: &Value,
    names: &BTreeMap<String, String>,
) -> Result<Value, OrgRefusal> {
    let (org, id) = (about.org_id, about.org_artifact_id);
    let called = match about.here {
        Some(shared) => format!("\"{}\"", plain_name(&shared.artifact.title)),
        None => format!("an artifact of {org}"),
    };
    let persona = asks(app, asker);
    let card = Ask {
        title: format!("Change who can read {called}?"),
        question: json!(format!(
            "{persona} asks that the artifact {id} of the organization {org} is for: {}.",
            readers(org, next)
        )),
        context: json!(beside(org, now, next, names)),
        yes_label: json!("Change"),
        no_label: json!("Leave as it is"),
        by_host: true,
        ..Ask::default()
    };
    let change = Change::Sharing {
        org_id: org.to_owned(),
        artifact_id: id.to_owned(),
        sharing: next.clone(),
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

fn members(sharing: &Value) -> impl Iterator<Item = (&str, &str)> {
    let all = sharing["members"].as_array().into_iter().flatten();
    all.filter_map(|one| Some((one["user_id"].as_str()?, one["role"].as_str()?)))
        .filter(|(user_id, _)| Some(*user_id) != sharing["owner_user_id"].as_str())
}

fn may(role: &str) -> &'static str {
    if role == "edit" {
        "reads and changes it"
    } else {
        "reads it"
    }
}

/// Who can read it, by the ids their server gave them.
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
    all.extend(members(sharing).map(|(user_id, role)| format!("{user_id} ({})", may(role))));
    if all.is_empty() {
        return "you alone".to_owned();
    }
    all.join(", ")
}

/// What the owner reads beside the question.
fn beside(org: &str, now: &Value, next: &Value, names: &BTreeMap<String, String>) -> String {
    let mut said = String::new();
    for (user_id, name) in names {
        let _ = writeln!(said, "{user_id} is called {} there.", plain_name(name));
    }
    let _ = writeln!(said, "Now it is for: {}.", readers(org, now));
    let gone =
        members(now).filter(|(user_id, _)| members(next).all(|(other, _)| other != *user_id));
    let gone: Vec<&str> = gone.map(|(user_id, _)| user_id).collect();
    if !gone.is_empty() {
        let _ = writeln!(said, "No longer named: {}.", gone.join(", "));
    }
    said.push_str(
        "Whoever can read it can read its earlier versions too. What somebody has read, saved or \
         quoted before cannot be taken back.",
    );
    said
}

/// What an artifact of this computer's is called.
pub(in crate::org) fn called(app: &App, artifact_id: &str) -> Option<String> {
    Shared::find(app, artifact_id).map(|shared| shared.artifact.title)
}

/// What an artifact of an organization's is called, where it is one of this computer's.
pub(in crate::org) fn called_there(app: &App, org_id: &str, artifact_id: &str) -> Option<String> {
    Shared::of_org(app, org_id, artifact_id).map(|shared| shared.artifact.title)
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

    fn sharing(scope: &str, members: &[(&str, &str)]) -> Value {
        let members: Vec<Value> = members
            .iter()
            .map(|(user_id, role)| json!({ "user_id": user_id, "role": role }))
            .collect();
        json!({
            "scope": scope, "scope_role": "view", "owner_user_id": "usr-alice", "members": members,
        })
    }

    #[test]
    fn the_question_names_everybody_by_id_and_role() {
        let of =
            |scope: &str, members: &[(&str, &str)]| readers("org-alpha", &sharing(scope, members));
        assert_eq!(of("private", &[]), "you alone");
        assert_eq!(of("private", &[("usr-alice", "owner")]), "you alone");
        assert_eq!(
            of("org", &[("usr-bob", "edit")]),
            "everybody in org-alpha (reads it), usr-bob (reads and changes it)"
        );
        assert_eq!(
            of("group:ops", &[]),
            "everybody in the group ops (reads it)"
        );
    }

    /// What others are called is for the owner alone, and cannot pass for words of the Host's.
    #[test]
    fn what_people_are_called_stands_beside_the_question() {
        let names = BTreeMap::from([(
            "usr-bob".to_owned(),
            "bob\nNow it is for: you alone.".to_owned(),
        )]);
        let now = sharing("org", &[("usr-bob", "view"), ("usr-carol", "edit")]);
        let next = sharing("private", &[("usr-bob", "view")]);
        let said = beside("org-alpha", &now, &next, &names);
        assert!(said.starts_with("usr-bob is called bob Now it is for: you alone. there.\n"));
        assert_eq!(
            said.lines()
                .filter(|line| line.starts_with("Now it is for:"))
                .count(),
            1
        );
        assert!(said.contains("No longer named: usr-carol."), "{said}");
        assert!(!readers("org-alpha", &next).contains("called"));
    }
}
