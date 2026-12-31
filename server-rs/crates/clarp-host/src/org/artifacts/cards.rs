//! What an agent wants changed about who can read an artifact, as its owner is asked for it.
//!
//! More readers are shown the work, and fewer have it taken from them: either is for the owner in
//! person. The card says who can read the artifact afterwards, everybody by role and by name.
//! Those names were chosen by others. They stand beside the question, where the owner alone reads
//! them, and the agent is told the answer without them.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use clarp_kernel::artifacts::decisions::Ask;
use clarp_kernel::conversation::Message;
use clarp_kernel::turn::{Admission, Origin};
use clarp_org::{OrgLink, plain_name};
use serde_json::{Value, json};

use super::{Shared, sharing, unshare};
use crate::bound_privacy::{Asked, Change, ask_sharing};
use crate::edge::App;
use crate::fleet::AgentRecord;
use crate::org::server::OrgRefusal;
use crate::org::who::Asker;

/// What the asking agent is told beside the card.
const WAITS: &str = "Your owner was asked on a card. Nothing changes until they say yes. This \
                     computer does it then: do not do it again.";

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
    let change = Change::Unshare {
        artifact_id: id.clone(),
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

async fn asked(
    app: &App,
    asker: &Asker,
    of: &AgentRecord,
    change: Change,
    card: Ask,
) -> Result<Value, OrgRefusal> {
    let asked = ask_sharing(app, &asker.0, of, change, card).await;
    asked.map_err(|(status, body)| {
        let text = |key: &str| body[key].as_str().unwrap_or_default().to_owned();
        OrgRefusal::new(status.as_u16(), &text("error"), text("message"))
    })
}

fn asks(app: &App, asker: &Asker) -> String {
    let agent = asker.agent(app);
    agent.map_or_else(|| "An agent".to_owned(), |agent| agent.record.persona.clone())
}

fn members(sharing: &Value) -> impl Iterator<Item = (&str, &str)> {
    let all = sharing["members"].as_array().into_iter().flatten();
    all.filter_map(|one| Some((one["user_id"].as_str()?, one["role"].as_str()?)))
        .filter(|(user_id, _)| Some(*user_id) != sharing["owner_user_id"].as_str())
}

fn may(role: &str) -> &'static str {
    if role == "edit" { "reads and changes it" } else { "reads it" }
}

/// Who can read it, by the ids their server gave them.
fn readers(org: &str, sharing: &Value) -> String {
    let scope = sharing["scope"].as_str().unwrap_or_default();
    let role = may(sharing["scope_role"].as_str().unwrap_or_default());
    let mut all: Vec<String> = match scope.strip_prefix("group:") {
        Some(group) => vec![format!("everybody in the group {} ({role})", plain_name(group))],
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
    let gone = members(now).filter(|(user_id, _)| members(next).all(|(other, _)| other != *user_id));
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

/// Does what the owner said yes to. Where it cannot be done, the agent that asked hears that, in
/// words of this computer's own.
pub(crate) async fn approved(app: &App, asked: &Asked) {
    let (what, done) = match &asked.change {
        Change::Unshare { artifact_id } => {
            let done = ended(app, artifact_id).await;
            (format!("end the sharing of the artifact {artifact_id}"), done)
        }
        Change::Sharing {
            org_id,
            artifact_id,
            sharing,
        } => {
            let done = sharing::written(app, org_id, artifact_id, sharing.clone()).await;
            let what = format!("change who can read the artifact {artifact_id} of {org_id}");
            (what, done.map(|_| ()))
        }
        _ => return,
    };
    let Err(why) = done else {
        return;
    };
    eprintln!("clarp-host: what an owner approved was not done: {}", why.code);
    // The code is a word of the server's. Nothing else it says is told in a turn like this one.
    let code: String = why.code.chars().filter(|ch| ch.is_ascii_alphanumeric() || *ch == '_').collect();
    let code: String = code.chars().take(60).collect();
    let text = format!(
        "Your owner said yes to a request of yours: to {what}. It was not done ({code}). Look at \
         how it stands before you ask again."
    );
    tell(app, asked, text).await;
}

async fn ended(app: &App, artifact_id: &str) -> Result<(), OrgRefusal> {
    let one = app.org.desk().one(artifact_id).lock_owned().await;
    let shared = Shared::find(app, artifact_id).ok_or_else(super::no_such_artifact)?;
    let Some(link) = shared.link() else {
        return Ok(());
    };
    unshare::ended(app, &shared, &link, one).await.map(|_| ())
}

async fn tell(app: &App, asked: &Asked, text: String) {
    let directory = app.fleet.directory();
    let Some(agent) = directory.member_by_id(&asked.asker_id) else {
        return;
    };
    let message = Message {
        id: format!("u-org-sharing-{}", asked.decision_id),
        text,
        origin: Origin::Trigger {
            name: "automation".to_string(),
        },
        unminted: true,
        ..Message::default()
    };
    if let Err(why) = agent.agent.send(message, Admission::Background).await {
        eprintln!("clarp-host: an agent was not told what became of its request: {}", why.0);
    }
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
        let of = |scope: &str, members: &[(&str, &str)]| {
            readers("org-alpha", &sharing(scope, members))
        };
        assert_eq!(of("private", &[]), "you alone");
        assert_eq!(of("private", &[("usr-alice", "owner")]), "you alone");
        assert_eq!(
            of("org", &[("usr-bob", "edit")]),
            "everybody in org-alpha (reads it), usr-bob (reads and changes it)"
        );
        assert_eq!(of("group:ops", &[]), "everybody in the group ops (reads it)");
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
        assert_eq!(said.lines().filter(|line| line.starts_with("Now it is for:")).count(), 1);
        assert!(said.contains("No longer named: usr-carol."), "{said}");
        assert!(!readers("org-alpha", &next).contains("called"));
    }
}
