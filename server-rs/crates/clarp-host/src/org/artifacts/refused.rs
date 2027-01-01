//! What waits to be sent and was refused, and not only for now, and what others made of an artifact
//! that cannot be saved here at the end of its being shared.
//!
//! Nothing of it is lost, and its owner hears of it once, for each reason. A change of an artifact
//! of this computer's stands in the artifact, and what an agent wrote into one of somebody else's
//! is kept with the reason it did not get there. What an agent wrote that has no part in the
//! organization any more becomes its owner's own. The owner is told on a card in the agent's chat
//! ([`Card`]): what the organization's server said, and what others wrote, is for them alone.

use std::sync::Arc;

use clarp_kernel::artifacts::New;
use clarp_kernel::artifacts::history::{Author, REVISION_CONFLICT};
use clarp_kernel::artifacts::shared::Says;
use clarp_org::{LinkState as State, OrgLink, plain_name, quoted, sha256_hex};
use serde_json::{Map, Value, json};

use super::cards;
use super::settle::{Now, Work};
use super::theirs::{Edit, Theirs, local_id};
use super::unshare::{Missing, do_without};
use crate::edge::App;
use crate::fleet::Member;
use crate::library::Want;
use crate::org::card::Card;
use crate::org::server::{OrgRefusal, SIGN_IN_REFUSED};

/// What such a card is known by begins with this.
const REFUSED: &str = "org-refused";
/// The same for what became the owner's.
const KEPT: &str = "org-kept";
/// What a change is called that nobody gave a title.
const UNSENT: &str = "A change that was not sent";

/// A text of a card.
fn document(title: String, summary: String, content: &str) -> Says {
    let mut payload = Map::new();
    payload.insert("content".to_owned(), json!(content));
    Says {
        kind: "document".to_owned(),
        title,
        summary,
        version_label: String::new(),
        payload,
        page: None,
    }
}

/// What a server said, as its owner reads it on a card. A picture is fetched by whoever is shown
/// it, and what stands in its address goes along: others' words are shown as they are written.
fn said(why: &OrgRefusal) -> String {
    plain(&format!("{}\n\n({})", why.message, why.word()))
}

fn plain(text: &str) -> String {
    quoted(text).replace("![", "\\![")
}

/// In whose chat its owner is told something about this agent: its own, or that of whoever made
/// it, where they see that one. Otherwise an agent of the organization's, or one of none, and of
/// these the one that was last at work. An agent that works for another organization hears nothing
/// of this one, except of what it did here itself.
fn holder(app: &App, org_id: &str, agent_id: &str) -> Option<Arc<Member>> {
    let directory = app.fleet.directory();
    let seen = |member: &Arc<Member>| member.record.archived_at_ms.is_none();
    let may_hear = |member: &Arc<Member>| {
        let works_for = member.record.org_id.as_deref();
        member.record.agent_id == agent_id || !app.org.works_elsewhere(works_for, org_id)
    };
    let mut next = Some(agent_id.to_owned());
    for _ in 0..directory.members.len() {
        let Some(member) = next.and_then(|id| directory.member_by_id(&id)) else {
            break;
        };
        if seen(member) && may_hear(member) {
            return Some(member.clone());
        }
        next = member.record.parent_agent_id.clone();
    }
    let rank = |member: &&Arc<Member>| {
        let (record, view) = (&member.record, member.agent.view());
        let last = view.status.last.as_ref();
        (
            seen(member),
            app.org.works_for(record.org_id.as_deref(), org_id),
            !record.is_helper_chat(),
            last.map_or(record.created_at_ms, |last| last.ended_at_ms),
        )
    };
    let all = directory.members.iter().filter(|member| may_hear(member));
    all.max_by_key(rank).cloned()
}

fn not_put(why: &str) -> OrgRefusal {
    let why = format!("This could not be put into a chat here: {why}");
    OrgRefusal::new(503, "not_kept", why)
}

/// Puts a card into the chat where the owner sees what becomes of this agent's.
async fn put(app: &App, org_id: &str, agent_id: &str, card: Card) -> Result<(), OrgRefusal> {
    let holder = holder(app, org_id, agent_id);
    let holder = holder.ok_or_else(|| not_put("there is no agent that may hear of it."))?;
    card.put(&holder).await.map_err(|why| not_put(&why))
}

// ---- an artifact of this computer's -------------------------------------------------------------

/// What the owner reads of something that was refused: a title, what it is about, and what becomes
/// of it.
struct Told {
    title: String,
    about: String,
    then: String,
}

/// `knows`: this computer belongs to the organization.
fn told(now: &Now, knows: bool) -> Option<Told> {
    let called = format!("\"{}\"", plain_name(&now.shown.title));
    let org_id = &now.link.org_id;
    if now.link.is_closed() {
        let id = &now.artifact.artifact_id;
        let then = match knows {
            true => format!(
                "It lies there for you alone, and that is tried again by itself. {}",
                do_without(id)
            ),
            false => format!(
                "It lies there for you alone. That goes on once this computer belongs to {org_id} \
                 again. To leave it there for good: pod-admin org artifact sync {id} --over."
            ),
        };
        return Some(Told {
            title: format!("{called} is not removed from {org_id} yet"),
            about: format!(
                "Nobody else can read {called} in the organization {org_id} any more. What is left \
                 of it there is still to be saved here and removed. That did not work:"
            ),
            then,
        });
    }
    let (title, about, then) = match &now.link.state {
        State::Beginning(begun) if begun.ends => (
            format!("{called} may be shared still"),
            format!(
                "{called} was to be shared with the organization {org_id} no more. That was \
                 refused:"
            ),
            "Whether it had got there before is not known here.",
        ),
        State::Beginning(begun) => {
            let readers = Value::Object(begun.asked.clone());
            let named = ["scope", "members"]
                .iter()
                .any(|key| readers.get(key).is_some());
            let readers = match named {
                true => format!(", for {}", cards::readers(org_id, &readers)),
                false => String::new(),
            };
            (
                format!("{called} is not shared"),
                format!(
                    "{called} was to be shared with the organization {org_id}{readers}. That was \
                     refused:"
                ),
                "Nothing of it is there. It waits as you wanted it, and is not tried again until \
                 you share it once more, with the same readers or with others. Or take it back: \
                 share it no more.",
            )
        }
        State::Sending(_) => (
            format!("A change of {called} is not sent"),
            format!(
                "{called} was changed here, and the organization {org_id} does not have that. It \
                 was refused:"
            ),
            "The others there see what it said before. Here it is as you changed it, and that \
             goes on waiting.",
        ),
        State::Stopping { .. } => (
            format!("{called} is still shared"),
            format!(
                "{called} was to be shared with the organization {org_id} no more. That was \
                 refused:"
            ),
            "Others there can still read it.",
        ),
        State::Live | State::Conflict(..) | State::Revoked | State::Uncompared { .. } => {
            return None;
        }
    };
    Some(Told {
        title,
        about,
        then: then.to_owned(),
    })
}

impl Work {
    /// Something of it waits and was refused. Where that is so for now alone it goes on by itself;
    /// otherwise its owner is told. `in_person`: they read it in the answer already.
    pub(super) fn tells(&self, why: &OrgRefusal, in_person: bool) {
        // That the two are apart stands on the artifact itself. A sign-in that is refused is told
        // once for everything.
        let elsewhere = [REVISION_CONFLICT, SIGN_IN_REFUSED].contains(&why.code.as_str());
        if why.passing() || elsewhere {
            return;
        }
        self.or_says(self.tells_once(why, in_person));
    }

    /// Nobody else can read it any more, and what is left of it there is still not here. Its owner
    /// is told that also where it may pass: they can do without it, and nothing else shows it.
    pub(super) fn tells_of_the_rest(&self, why: &OrgRefusal) {
        let elsewhere = why.is_silence() || why.code == SIGN_IN_REFUSED;
        let now = self.now().ok().flatten();
        if elsewhere || !now.is_some_and(|now| now.link.is_closed()) {
            return self.tells(why, false);
        }
        self.or_says(self.tells_once(why, false));
    }

    /// What of it is not here now that it is over there.
    pub(super) fn tells_missing(&self, now: &Now, missing: Missing) {
        let Some(words) = missing.words() else {
            return;
        };
        let (id, org_id) = (&self.artifact_id, &now.link.org_id);
        let called = format!("\"{}\"", plain_name(&now.shown.title));
        let over = format!("is shared with the organization {org_id} no more");
        let card = Card {
            neutral: document(
                format!("Not all saved from {org_id}"),
                format!("About the artifact {id}."),
                &format!(
                    "The artifact {id} {over}. Something that others had made of it there could \
                     not be saved here. What that is, is for your owner to read."
                ),
            ),
            owners: document(
                format!("Not all of {called} is here"),
                format!("{org_id}: it is shared there no more."),
                &format!(
                    "{called} {over}, and nothing of it is left there. {words} Where a version \
                     here shows such a file, it leads nowhere."
                ),
            ),
            by: Author::Unknown,
            once: format!("{REFUSED}:{id}:{}:missing", now.link.org_artifact_id),
        };
        self.or_says(self.puts(org_id, card));
    }

    fn or_says(&self, told: Result<(), OrgRefusal>) {
        if let Err(why) = told {
            eprintln!(
                "clarp-host: nobody is told that something of {} was refused: {why}",
                self.artifact_id
            );
        }
    }

    fn puts(&self, org_id: &str, card: Card) -> Result<(), OrgRefusal> {
        let agent_id = &self.holder.record.agent_id;
        self.runtime
            .block_on(put(&self.app, org_id, agent_id, card))
    }

    fn tells_once(&self, why: &OrgRefusal, in_person: bool) -> Result<(), OrgRefusal> {
        let Some(now) = self.now()? else {
            return Ok(());
        };
        let closed = now.link.is_closed();
        // Of what is left of one that is closed its owner hears once, whatever is in the way.
        let heard = match closed {
            true => now.link.told_of.is_some(),
            false => now.link.told_of.as_ref() == Some(&why.code),
        };
        let Some(told) = told(&now, self.knows(&now)).filter(|_| !heard) else {
            return Ok(());
        };
        let since = match &now.link.state {
            State::Beginning(begun) => begun.since,
            _ => now
                .link
                .pending()
                .map_or_else(|| self.clock(), |waits| waits.since),
        };
        if !in_person {
            let (id, org_id, word) = (&self.artifact_id, &now.link.org_id, why.word());
            let neutral = match closed {
                true => document(
                    format!("Not removed from {org_id} yet"),
                    format!("About the artifact {id}: {word}."),
                    &format!(
                        "Nobody else can read the artifact {id} in the organization {org_id} any \
                         more. What is left of it there could not be saved here yet ({word}), and \
                         is removed once it is. That is tried again by itself. {}",
                        do_without(id)
                    ),
                ),
                false => document(
                    format!("Not sent to {org_id}"),
                    format!("About the artifact {id}: {word}."),
                    &format!(
                        "Something about the artifact {id} was to go to the organization {org_id}, \
                         and was refused ({word}). What was said about it is for your owner to \
                         read."
                    ),
                ),
            };
            let once = match closed {
                // The same one may be closed, opened again and closed once more.
                true => {
                    let (there, which) = (&now.link.org_artifact_id, now.link.sharing_revision);
                    format!("{REFUSED}:{id}:{there}:{which}:closed")
                }
                false => format!("{REFUSED}:{id}:{since}:{word}"),
            };
            let card = Card {
                neutral,
                owners: document(
                    told.title,
                    format!("{org_id}: {word}."),
                    &format!("{}\n\n{}\n\n{}", told.about, said(why), told.then),
                ),
                by: Author::Unknown,
                once,
            };
            self.puts(org_id, card)?;
        }
        self.relink(|now| {
            Some(OrgLink {
                told_of: Some(why.code.clone()),
                ..now.link.clone()
            })
        })
    }
}

// ---- an artifact of somebody else's -------------------------------------------------------------

/// What an agent wrote, in words. What it wrote of a text is that text and nothing else.
fn words_of(edit: &Edit) -> String {
    let content = edit.text("content");
    if !content.trim().is_empty() {
        return content.to_owned();
    }
    let named = [
        ("title", "Title"),
        ("summary", "Summary"),
        ("version_label", "Version"),
        ("content_type", "Kind of text"),
    ];
    let lines = named.iter().filter_map(|(field, called)| {
        let says = edit.fields.get(*field)?;
        let says = says.as_str().filter(|says| !says.trim().is_empty());
        Some(format!("{called}: {}", says.unwrap_or("none")))
    });
    let lines: Vec<String> = lines.collect();
    lines.join("\n\n")
}

fn title_of(edit: &Edit) -> String {
    match edit.text("title").trim() {
        "" => UNSENT.to_owned(),
        title => title.to_owned(),
    }
}

/// What is the same for as long as it is the same change.
fn mark(edit: &Edit) -> String {
    let fields = serde_json::to_vec(&edit.fields).unwrap_or_default();
    sha256_hex(&fields)[..16].to_owned()
}

/// What an agent is called that wrote something, also once it is gone.
fn persona(app: &App, agent_id: &str) -> String {
    let directory = app.fleet.directory();
    let here = directory.member_by_id(agent_id);
    let here = here.map(|agent| agent.record.persona.clone());
    let gone = || {
        directory
            .gone
            .get(agent_id)
            .map(|(persona, _)| persona.clone())
    };
    here.or_else(gone).unwrap_or_else(|| "An agent".to_owned())
}

/// What an agent wrote into an artifact of somebody else's was refused. It goes on waiting, and its
/// owner is told once for each reason. Answers the change as it waits from then on.
pub(super) async fn tells_of(
    app: &App,
    org_id: &str,
    id: &str,
    edit: Edit,
    why: &OrgRefusal,
) -> Edit {
    let told = edit.told_of.as_ref() == Some(&why.code);
    if why.passing() || told || why.code == SIGN_IN_REFUSED {
        return edit;
    }
    let (local, word) = (local_id(org_id, id), why.word());
    let who = plain_name(&persona(app, &edit.agent_id));
    let (then, choose) = match edit.conflict {
        Some(_) => (
            "Both are kept. What it wrote goes over what stands there with --over, and is given up \
             with --theirs:",
            format!("pod-admin org artifact sync {local} --over (or --theirs)"),
        ),
        None => (
            "It goes on waiting. It is given up with:",
            format!("pod-admin org artifact sync {local} --theirs"),
        ),
    };
    let card = Card {
        neutral: document(
            format!("Not sent to {org_id}"),
            format!("About the artifact {id}: {word}."),
            &format!(
                "What was written here into the artifact {id} of the organization {org_id} was \
                 refused ({word}). {then} {choose}. What was said about it is for your owner to \
                 read."
            ),
        ),
        owners: document(
            format!("What {who} wrote is not sent"),
            format!("{org_id}: {word}."),
            &format!(
                "What {who} wrote into the artifact {id} of the organization {org_id} is not \
                 there. It was refused:\n\n{}\n\n{who} had written:\n\n{}\n\n{then} `{choose}`.",
                said(why),
                plain(&words_of(&edit)),
            ),
        ),
        by: Author::Unknown,
        once: format!("{REFUSED}:{local}:{}:{word}", mark(&edit)),
    };
    match put(app, org_id, &edit.agent_id, card).await {
        Ok(()) => Edit {
            told_of: Some(why.code.clone()),
            ..edit
        },
        Err(why) => {
            eprintln!("clarp-host: nobody is told that a change of {id} was refused: {why}");
            edit
        }
    }
}

/// What an agent wrote into an artifact this member can read no more is its own: it becomes an
/// artifact of this computer, for nobody else. Where its owner does not see that agent any more, it
/// is theirs.
pub(super) async fn stays_its_own(
    app: &App,
    agent: &Member,
    org_id: &str,
    id: &str,
    edit: &Edit,
) -> Result<(), OrgRefusal> {
    if agent.record.archived_at_ms.is_some() {
        let why = "the artifact is no longer shared with you.";
        return is_the_owners(app, org_id, id, edit, why).await;
    }
    let want = Want::Create {
        new: New {
            kind: "document".to_owned(),
            title: title_of(edit),
            summary: format!(
                "Written for an artifact in {org_id} that is no longer shared with you."
            ),
            status: "ready".to_owned(),
            payload: Some(json!({ "content": words_of(edit) })),
            ..New::default()
        },
        by: Author::Agent(agent.record.persona.clone()),
        taken_elsewhere: false,
        live_elsewhere: false,
    };
    let made = agent.agent.artifact(want).await?;
    made.map(|_| ()).map_err(|why| not_put(&why.message))
}

/// What an agent wrote cannot go there any more, for this reason. It is its owner's from here on:
/// an artifact on this computer that they alone read.
pub(super) async fn is_the_owners(
    app: &App,
    org_id: &str,
    id: &str,
    edit: &Edit,
    why: &str,
) -> Result<(), OrgRefusal> {
    let persona = persona(app, &edit.agent_id);
    let card = Card {
        neutral: document(
            UNSENT.to_owned(),
            format!("For the artifact {id} of the organization {org_id}."),
            &format!(
                "An agent wrote this for the artifact {id} of the organization {org_id}, and it \
                 could not go there any more. It is for your owner to read."
            ),
        ),
        owners: document(
            title_of(edit),
            format!(
                "Written by {} for the artifact {id} of the organization {org_id}. It was not \
                 sent: {why}",
                plain_name(&persona)
            ),
            &words_of(edit),
        ),
        by: Author::Agent(persona),
        once: format!("{KEPT}:{}:{}", local_id(org_id, id), mark(edit)),
    };
    put(app, org_id, &edit.agent_id, card).await
}

/// This computer is about to leave an organization. What its agents wrote there that was not sent
/// yet is its owner's own before anything of the organization goes from here. Where that cannot be,
/// the organization is not left: whoever leaves it all the same gives that up first.
pub(in crate::org) async fn keeps_what_waits(app: &App, org_id: &str) -> Result<(), OrgRefusal> {
    // Where nothing is kept of it, nothing waits either.
    let Ok(theirs) = Theirs::of(&app.org, org_id) else {
        return Ok(());
    };
    for id in theirs.ids() {
        if let Some(edit) = theirs.get(&id).waits {
            let why = format!("this computer left {org_id} before it could be.");
            let kept = is_the_owners(app, org_id, &id, &edit, &why).await;
            kept.map_err(|refused| {
                let message = format!(
                    "{org_id} is not left: what {} wrote for the artifact {id} there is not sent \
                     yet, and would be lost. {} To give it up: pod-admin org artifact sync {} \
                     --theirs.",
                    plain_name(&persona(app, &edit.agent_id)),
                    refused.message,
                    local_id(org_id, &id),
                );
                OrgRefusal { message, ..refused }
            })?;
        }
    }
    Ok(())
}
