//! Artifacts that come with an agent that moves here.
//!
//! An agent's library moves with it: each artifact as the Host it was on showed it
//! (`GET /artifacts`), and what it was, revision by revision
//! (`GET /artifacts/<id>/revisions`). Nothing of it is made here and nothing is judged
//! anew. An artifact keeps its id, its times, its state and its history, with who wrote each
//! revision; a request to the user is as open or as answered as it was, and an answer that still
//! waited to be told to its agent is told here; pages and earlier payloads are kept beside the
//! log like any others. The files it names come after it.
//!
//! What others in an organization made of one is shown to its owner here as it was there, and
//! stays apart from what the artifact says itself ([`super::shared`]).

use std::collections::BTreeSet;

use serde_json::{Map, Value, json};

use super::decisions::{Decision, Delivery};
use super::history::{self, Author, Blob, Fresh, InOrg, RevisionRecord};
use super::reports::{self, Page};
use super::shared::{Says, There};
use super::{Artifact, ArtifactBook, Maker, Refused, STATUSES, TYPES, refuse, valid_id};

/// An artifact that arrived: as it is kept, what it was, and the pages to keep beside the log
/// before any of it is written.
#[derive(Debug, Clone, PartialEq)]
pub struct Arrived {
    pub artifact: Artifact,
    pub revisions: Vec<Fresh>,
    pub pages: Vec<String>,
}

fn text(shown: &Value, name: &str) -> String {
    let said = shown.get(name).and_then(Value::as_str);
    said.unwrap_or("").to_string()
}

fn whole(shown: &Value, name: &str) -> Option<i64> {
    shown.get(name).and_then(Value::as_i64)
}

/// A yes or no, as a truth value or as the number a table keeps it as.
fn truth(shown: &Value, name: &str) -> bool {
    match shown.get(name) {
        Some(Value::Bool(truth)) => *truth,
        Some(Value::Number(number)) => number.as_i64() != Some(0),
        _ => false,
    }
}

impl Decision {
    /// A request to the user as another Host showed it on its artifact: what was asked,
    /// how it stands, what was answered.
    fn taken_over(shown: &Value) -> Result<Self, Refused> {
        let decision_id = text(shown, "decision_id");
        let status = text(shown, "status");
        if decision_id.is_empty() || status.is_empty() {
            return refuse("a request to the user came without what it asks");
        }
        let resolved_choice = text(shown, "resolved_choice");
        let resolved_at = whole(shown, "resolved_at");
        let answer = shown.get("answer").cloned().unwrap_or(Value::Null);
        // How it ended, when its agent was not told yet: it is told here.
        let delivery = truth(shown, "delivery_pending").then(|| Delivery {
            status: "pending".to_string(),
            choice: resolved_choice.clone(),
            answer: answer.clone(),
            created_at: resolved_at.unwrap_or(0),
            delivered_at: None,
            synthesize_audio: false,
            hold_until: None,
        });
        let options = shown.get("options").and_then(Value::as_array);
        let recommended = shown.get("recommended_option_id").and_then(Value::as_str);
        Ok(Self {
            decision_id,
            question: text(shown, "question"),
            context: text(shown, "context"),
            yes_label: text(shown, "yes_label"),
            no_label: text(shown, "no_label"),
            status,
            resolved_choice,
            resolved_at,
            resolved_by: text(shown, "resolved_by"),
            chat_answer: None,
            revision: whole(shown, "revision").unwrap_or(1),
            expires_at: whole(shown, "expires_at"),
            snoozed_until: whole(shown, "snoozed_until"),
            response_type: text(shown, "response_type"),
            options: options.cloned().unwrap_or_default(),
            allow_custom_text: truth(shown, "allow_custom_text"),
            recommended_option_id: recommended.map(str::to_string),
            blocks_progress: truth(shown, "blocks_progress"),
            priority_reason: text(shown, "priority_reason"),
            urgency: text(shown, "urgency"),
            response_effort: text(shown, "response_effort"),
            deadline_at: whole(shown, "deadline_at"),
            answer,
            delivery,
            undone: 0,
            from_room: truth(shown, "from_room"),
            // What the Host before this one was to do itself, this one was never asked for.
            by_host: false,
            said: shown
                .get("said")
                .and_then(|said| serde_json::from_value(said.clone()).ok()),
            for_agent: None,
            by_name: None,
            host_managed_answer: false,
        })
    }
}

/// A payload that came from another Host, as it may be kept here: a native layout loses the
/// programs it ran there. A page is taken out of it, to be kept beside the log.
fn brought(
    kind: &str,
    given: Option<&Map<String, Value>>,
) -> Result<(Map<String, Value>, Option<String>), Refused> {
    let mut payload = given.cloned().unwrap_or_default();
    if kind == clarp_artifacts::native_ui::KIND {
        payload = clarp_artifacts::native_ui::imported(&payload).map_err(|message| Refused {
            why: super::Why::Value,
            message,
        })?;
    }
    if kind != "html_form" {
        return Ok((payload, None));
    }
    match payload.remove("content") {
        Some(Value::String(content)) => Ok((payload, Some(content))),
        _ => Ok((payload, None)),
    }
}

/// The number another Host gave a revision; 0 where it kept none.
fn number(shown: &Value) -> u64 {
    shown.get("revision").and_then(Value::as_u64).unwrap_or(0)
}

/// Who made a revision in the organization its artifact was shared with, and its number there.
fn in_org(shown: &Value) -> Option<InOrg> {
    // Which artifact it was there is said only where its link comes along.
    let artifact_id = text(shown, "org_artifact_id");
    let org = InOrg {
        artifact_id: Some(artifact_id)
            .filter(|id| valid_id(id))
            .unwrap_or_default(),
        revision: shown
            .get("org_revision")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        user_id: text(shown, "updated_by"),
        name: text(shown, "updated_by_name"),
        agent: text(shown, "updated_by_agent"),
    };
    (org != InOrg::default()).then_some(org)
}

/// What an artifact of this kind was on the Host it came from, the oldest first, with its pages.
/// A Host that numbered its revisions gave their numbers, and they are kept: links and answers
/// name them. An older one gave them in the order it lists them in, and they are counted in it.
fn was(
    artifact_id: &str,
    kind: &str,
    given: &[Value],
    pages: &mut Vec<String>,
) -> Result<Vec<Fresh>, Refused> {
    let mut given: Vec<&Value> = given.iter().collect();
    given.sort_by_cached_key(|shown| {
        let at = whole(shown, "created_at").unwrap_or(0);
        (number(shown), at, text(shown, "version"))
    });
    let mut was: Vec<Fresh> = Vec::new();
    for shown in given {
        let Some(payload) = shown.get("payload").and_then(Value::as_object) else {
            continue;
        };
        let another = Some(text(shown, "type")).filter(|its| !its.is_empty() && its != kind);
        let kind = another.as_deref().unwrap_or(kind);
        let (payload, content) = brought(kind, Some(payload))?;
        // A page that did not come is not taken for an empty one.
        if kind == "html_form" && content.is_none() {
            continue;
        }
        let last = was.last().map_or(0, |last| last.record.revision.number);
        let mut files = BTreeSet::new();
        // None of its files is here yet: one that is named by its id alone is known by its form.
        let known = |id: &str| id.starts_with("asset_");
        for value in payload.values().chain(shown.get("payload")) {
            history::files_named(value, &known, &mut files);
        }
        let body = history::written(&payload);
        let revision = history::Revision {
            number: number(shown).max(last + 1),
            version: reports::version_of(&payload),
            version_label: history::label(shown.get("version_label").unwrap_or(&Value::Null))
                .unwrap_or_default(),
            title: text(shown, "title"),
            summary: text(shown, "summary"),
            created_at: whole(shown, "created_at").unwrap_or(0),
            author: Author::from(text(shown, "author").as_str()),
            restored_from: shown.get("restored_from").and_then(Value::as_u64),
            body: Blob::of(&body),
            page: content.as_deref().map(Page::of),
            files: files.into_iter().collect(),
            org: in_org(shown),
            others: truth(shown, "others"),
            kind: another,
        };
        pages.extend(content);
        was.push(Fresh {
            record: RevisionRecord {
                artifact_id: artifact_id.to_owned(),
                revision,
            },
            body,
        });
    }
    Ok(was)
}

/// An artifact that its Host showed with what others made of it: that is what its owner is shown
/// here too, and the artifact itself says what it last said without them.
fn apart(shown: Artifact, kind: &str, revisions: &[Fresh]) -> Artifact {
    let own = revisions.iter().rfind(|one| !one.record.revision.others);
    let own = own.and_then(|one| {
        let payload = history::payload_of(&one.body)?;
        Some((&one.record.revision, payload))
    });
    let (says, number) = match own {
        Some((revision, payload)) => {
            let says = Says {
                kind: kind.to_owned(),
                title: revision.title.clone(),
                summary: revision.summary.clone(),
                version_label: revision.version_label.clone(),
                payload,
                page: revision.page.clone(),
            };
            (says, revision.number)
        }
        // Nobody else's words are taken for the agent's own, also where its own are gone.
        None => {
            let gone = "What this artifact said before others changed it did not come along.";
            let payload = json!({ "content": gone });
            let says = Says {
                kind: "document".to_owned(),
                title: "Shared artifact".to_owned(),
                payload: payload.as_object().cloned().unwrap_or_default(),
                ..Says::default()
            };
            (says, 1)
        }
    };
    let there = There {
        says: shown.says_itself(),
        revision: shown.revision,
    };
    Artifact {
        revision: number,
        there: Some(Box::new(there)),
        ..shown.saying(says)
    }
}

impl ArtifactBook {
    /// An artifact that comes with an agent that moves here, as the Host it was on showed
    /// it, with what it was there. `taken` says whether an artifact has this id
    /// anywhere on this Host already.
    pub fn taken_over(
        &self,
        maker: Maker<'_>,
        shown: &Value,
        revisions: &[Value],
        taken: &dyn Fn(&str) -> bool,
    ) -> Result<Arrived, Refused> {
        let artifact_id = text(shown, "artifact_id");
        if !valid_id(&artifact_id) {
            return refuse("invalid artifact id");
        }
        if text(shown, "agent_id") != maker.agent_id {
            return refuse("the artifact is not this agent's");
        }
        if taken(&artifact_id) {
            return refuse("an artifact with this id is here already");
        }
        let (kind, status) = (text(shown, "type"), text(shown, "status"));
        if !TYPES.contains(&kind.as_str()) {
            return refuse("unsupported artifact type");
        }
        if !STATUSES.contains(&status.as_str()) {
            return refuse("unsupported artifact status");
        }
        // A page is kept beside the log, and the artifact names it: its own, and every one
        // it had.
        let given = shown.get("payload").and_then(Value::as_object);
        let (payload, content) = brought(&kind, given)?;
        let lost = kind == "html_form" && truth(shown, "content_missing");
        let content = content.filter(|_| !lost);
        let page = match lost {
            true => Some(Page::lost()),
            false => content.as_deref().map(Page::of),
        };
        let mut pages: Vec<String> = content.into_iter().collect();
        // What others made of an artifact may be shown as another kind than it has itself.
        let itself = |row: &&Value| !truth(row, "others");
        let own = revisions
            .iter()
            .filter(itself)
            .max_by_key(|row| number(row));
        let own_kind = own
            .map(|row| text(row, "type"))
            .filter(|kind| TYPES.contains(&kind.as_str()))
            .unwrap_or_else(|| kind.clone());
        let revisions = if history::keeps_history(&own_kind) {
            was(&artifact_id, &own_kind, revisions, &mut pages)?
        } else {
            Vec::new()
        };
        let decision = match kind.as_str() {
            "decision" | "question" => {
                let asked = shown.get("decision").unwrap_or(&Value::Null);
                Some(Decision::taken_over(asked)?)
            }
            _ => None,
        };
        let artifact = Artifact {
            // A Host shows no others than those it checked. What they play follows them here.
            audio_chapters_validated: super::chapters::hold(&kind, &payload, &|_| true),
            artifact_id,
            agent_id: maker.agent_id.to_string(),
            memberships: Default::default(),
            library_id: format!("agent:{}", maker.agent_id),
            session: maker.session.to_string(),
            kind,
            title: text(shown, "title"),
            summary: text(shown, "summary"),
            version_label: history::label(shown.get("version_label").unwrap_or(&Value::Null))
                .unwrap_or_default(),
            // The one it showed there, also where the bytes of the newest did not come along.
            revision: revisions.last().map_or(0, |last| {
                let shown = shown.get("history_revision").and_then(Value::as_u64);
                last.record.revision.number.max(shown.unwrap_or(0))
            }),
            status,
            reference_id: text(shown, "reference_id"),
            payload,
            created_at: whole(shown, "created_at").unwrap_or(0),
            updated_at: whole(shown, "updated_at").unwrap_or(0),
            completed_at: whole(shown, "completed_at"),
            deleted_at: None,
            archived_at: whole(shown, "archived_at"),
            pinned_at: whole(shown, "pinned_at"),
            decision,
            page,
            revisions: Vec::new(),
            // What users answered where it was is in its conversation; a form that arrives
            // takes answers anew.
            submissions: Vec::new(),
            taken_back: Vec::new(),
            // Only this Host's own proof of a turn names one: none for what came.
            source_trace_id: String::new(),
            // Where it was shared is that Host's to keep up to date until the agent lives here, and
            // this one may belong to no organization at all.
            org_sync: None,
            share_links: None,
            from_outside: None,
            there: None,
        };
        let last = revisions
            .iter()
            .rfind(|one| one.record.revision.number <= artifact.revision);
        let artifact = match last {
            Some(last) if last.record.revision.others => apart(artifact, &own_kind, &revisions),
            _ => artifact,
        };
        Ok(Arrived {
            artifact,
            revisions,
            pages,
        })
    }
}
