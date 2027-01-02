//! A request to the user that asks for the answers to an HTML form.
//!
//! Whether a form waits for its user is not told by the form: a page with fields may be a plan
//! its agent cannot go on without, or a tool the user may leave alone. Whoever judges that it
//! waits asks the user with an ordinary request that names the form ([`FORM`] in its payload).
//! While that request is open the form blocks in Updates; the answers to the form close it.

use std::collections::BTreeSet;

use serde_json::{Value, json};

use super::{Artifact, ArtifactBook, reports};

/// The key of a request's payload that names the form it asks the user to fill in.
pub const FORM: &str = "form_artifact_id";
/// The key of a request's payload that names the answers to the form that closed it.
const ANSWERED_BY: &str = "answered_by_submission";

/// Whether an HTML form takes answers. A page that takes none is a report.
pub fn takes_answers(form: &Artifact) -> bool {
    form.kind == "html_form"
        && form.payload.get("read_only") != Some(&Value::Bool(true))
        && form.payload.get("answer_schema") != Some(&reports::read_only_schema())
}

/// Whether answers to an HTML form would still be taken.
fn accepting(form: &Artifact) -> bool {
    takes_answers(form)
        && form.deleted_at.is_none()
        && matches!(form.status.as_str(), "ready" | "active")
}

/// Whether an HTML form could still be answered, and never was.
pub fn unanswered(form: &Artifact) -> bool {
    accepting(form) && form.submissions.is_empty()
}

impl Artifact {
    /// The form this request asks its user to fill in.
    pub fn form_asked(&self) -> Option<&str> {
        self.decision.as_ref()?;
        self.payload.get(FORM)?.as_str()
    }
}

impl ArtifactBook {
    /// The forms the user is asked to fill in by a request that is open.
    pub fn forms_asked(&self, now: i64) -> BTreeSet<&str> {
        self.artifacts()
            .filter(|card| card.deleted_at.is_none())
            .filter(|card| card.decision.as_ref().is_some_and(|d| d.open(now)))
            .filter_map(Artifact::form_asked)
            .collect()
    }

    /// The requests that ask for this form, by their decision ids.
    pub fn requests_for(&self, form_id: &str) -> Vec<String> {
        self.asking(form_id)
            .filter_map(|card| Some(card.decision.as_ref()?.decision_id.clone()))
            .collect()
    }

    fn asking<'a>(&'a self, form_id: &'a str) -> impl Iterator<Item = &'a Artifact> {
        self.artifacts()
            .filter(move |card| card.form_asked() == Some(form_id))
    }

    /// The requests for a form as a change of the form leaves them, those it changes: answered
    /// with the form's answers, open again when those are taken back, and withdrawn when the
    /// form takes no more. None of it is told to the agent: the form's answers are.
    pub fn requests_after(&self, form: &Artifact, now: i64) -> Vec<Artifact> {
        if form.kind != "html_form" {
            return Vec::new();
        }
        self.asking(&form.artifact_id)
            .filter_map(|card| {
                let decision = card.decision.as_ref()?;
                let closed_by = card.payload.get(ANSWERED_BY).and_then(Value::as_str);
                if decision.status == "pending" {
                    if let Some(given) = form.submissions.last() {
                        return Some(answered(card, &given.submission_id, now));
                    }
                    return (!accepting(form)).then(|| super::decisions::withdrawn(card, now));
                }
                let back = closed_by.is_some_and(|id| form.taken_back.iter().any(|b| b == id));
                (back && unanswered(form)).then(|| reopened(card, now))
            })
            .collect()
    }

    /// The form a new request asks for, brought back into Updates when it was put away: a
    /// phone puts away what is there for review as its chat opens.
    pub fn brought_back(&self, request: &Artifact, now: i64) -> Option<Artifact> {
        let form = self.get(request.form_asked()?)?;
        form.archived_at?;
        Some(Artifact {
            archived_at: None,
            updated_at: now.max(form.updated_at + 1),
            ..form.clone()
        })
    }
}

fn answered(card: &Artifact, submission_id: &str, now: i64) -> Artifact {
    let now = now.max(card.updated_at + 1);
    let mut card = card.clone();
    card.status = "completed".to_string();
    card.updated_at = now;
    card.completed_at = Some(now);
    card.payload
        .insert(ANSWERED_BY.to_string(), json!(submission_id));
    if let Some(decision) = card.decision.as_mut() {
        decision.status = "answered".to_string();
        decision.resolved_choice = "answered".to_string();
        decision.resolved_by = "user".to_string();
        decision.resolved_at = Some(now);
        decision.snoozed_until = None;
        decision.revision += 1;
    }
    card
}

fn reopened(card: &Artifact, now: i64) -> Artifact {
    let mut card = card.clone();
    card.status = "active".to_string();
    card.updated_at = now.max(card.updated_at + 1);
    card.completed_at = None;
    card.payload.remove(ANSWERED_BY);
    if let Some(decision) = card.decision.as_mut() {
        decision.status = "pending".to_string();
        decision.resolved_choice = String::new();
        decision.resolved_by = String::new();
        decision.resolved_at = None;
        decision.revision += 1;
    }
    card
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::super::decisions::Ask;
    use super::super::forms::Submission;
    use super::super::{Ctx, Maker, New, updates};
    use super::*;

    const MAKER: Maker<'static> = Maker {
        agent_id: "a",
        session: "alice",
        persona: "Alice",
    };

    fn with(book: &mut ArtifactBook, make: impl Fn(&ArtifactBook, &mut Ctx<'_>) -> Artifact) {
        let mut ids = 0;
        let mut ctx = Ctx {
            now_ms: 10,
            token_hex: &mut |n| {
                ids += 1;
                format!("{ids:0n$}")
            },
            taken: &|_| false,
            published: &Default::default(),
            elsewhere: &|_| false,
            page: &|_| None,
            body: &|_| None,
        };
        let made = make(book, &mut ctx);
        book.apply(&ArtifactBook::record(&made, 10));
    }

    fn form(book: &mut ArtifactBook, id: &str) {
        with(book, |book, ctx| {
            let new = New {
                kind: "html_form".into(),
                status: "ready".into(),
                title: id.into(),
                artifact_id: id.into(),
                payload: Some(json!({"version": "1", "content": "<p>Plan</p>",
                    "answer_schema": {"type": "object", "properties": {"pick": {"type": "string"}}}})),
                ..New::default()
            };
            book.create(MAKER, &new, ctx).unwrap().artifact
        });
    }

    fn ask(book: &mut ArtifactBook, form_id: &str) {
        with(book, |book, ctx| {
            let ask = Ask {
                title: "Fill it in".into(),
                question: json!("What do you choose?"),
                response_type: json!("text_input"),
                payload: Some(json!({ FORM: form_id })),
                ..Ask::default()
            };
            book.ask(MAKER, &ask, ctx).unwrap()
        });
    }

    fn change(book: &mut ArtifactBook, form: Artifact, now: i64) -> Vec<Artifact> {
        let cards = book.requests_after(&form, now);
        for changed in std::iter::once(&form).chain(&cards) {
            book.apply(&ArtifactBook::record(changed, now));
        }
        cards
    }

    fn bucket(book: &ArtifactBook, id: &str) -> Option<&'static str> {
        let asked = book.forms_asked(100).contains(id);
        updates::bucket(book.any(id).unwrap(), asked, 100)
    }

    #[test]
    fn a_form_blocks_only_while_a_request_asks_for_it() {
        let mut book = ArtifactBook::new();
        form(&mut book, "plan");
        form(&mut book, "tool");
        assert_eq!(bucket(&book, "plan"), Some("review"));
        ask(&mut book, "plan");
        assert_eq!(bucket(&book, "plan"), Some("blocking"));
        assert_eq!(bucket(&book, "tool"), Some("review"));

        let mut sent = book.any("plan").unwrap().clone();
        sent.submissions.push(Submission {
            submission_id: "first".into(),
            version: "1".into(),
            revision: 1,
            payload_hash: String::new(),
            synthesize_audio: false,
            created_at: 20,
            prompt: None,
            delivered_at: None,
            answers: None,
            hold_until: None,
            reopen_status: None,
            by_a_tool: false,
        });
        let cards = change(&mut book, sent, 20);
        assert_eq!(cards.len(), 1);
        let decision = cards[0].decision.as_ref().unwrap();
        assert_eq!(decision.status, "answered");
        // The form's own answers are what the agent is told.
        assert!(decision.delivery.is_none());
        assert_eq!(bucket(&book, "plan"), Some("review"));

        let mut back = book.any("plan").unwrap().clone();
        back.submissions.clear();
        back.taken_back.push("first".into());
        let cards = change(&mut book, back, 30);
        assert!(cards[0].decision.as_ref().unwrap().open(30));
        assert_eq!(bucket(&book, "plan"), Some("blocking"));
    }

    #[test]
    fn the_request_for_a_form_that_is_gone_is_withdrawn() {
        let mut book = ArtifactBook::new();
        form(&mut book, "plan");
        ask(&mut book, "plan");
        let untouched = book.any("plan").unwrap().clone();
        assert!(book.requests_after(&untouched, 20).is_empty());
        let cancelled = Artifact {
            status: "cancelled".into(),
            ..untouched
        };
        let cards = change(&mut book, cancelled, 20);
        assert_eq!(
            cards[0].decision.as_ref().unwrap().resolved_choice,
            "withdrawn"
        );
        assert_eq!(bucket(&book, "plan"), None);
    }

    #[test]
    fn a_request_brings_back_a_form_that_was_put_away() {
        let mut book = ArtifactBook::new();
        form(&mut book, "plan");
        ask(&mut book, "plan");
        let card = book.artifacts().find(|a| a.decision.is_some()).unwrap();
        let card = card.clone();
        assert!(book.brought_back(&card, 20).is_none());
        let away = Artifact {
            archived_at: Some(15),
            ..book.any("plan").unwrap().clone()
        };
        book.apply(&ArtifactBook::record(&away, 15));
        let form = book.brought_back(&card, 20).unwrap();
        assert_eq!((form.archived_at, form.updated_at), (None, 20));
    }
}
