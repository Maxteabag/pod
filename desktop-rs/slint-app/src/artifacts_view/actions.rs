//! An artifact ID alone cannot carry a choice or a confirmation across Hosts.
use std::cell::RefCell;
use std::collections::HashMap;

use clarp_core::own_sharing::LeftThere;
use clarp_core::tr;
use clarp_engine::{Engine, MediaPairing};
use serde_json::Value;

use crate::App;

// i18n-screen: artifacts

#[derive(PartialEq)]
struct Owner {
    origin: String,
    pairing: MediaPairing,
    session: String,
}

impl Owner {
    fn resolve(engine: &Engine, id: &str, row: &Value) -> Option<Self> {
        let owner = engine.form_owner(id)?;
        let pairing = owner.media_pairing_for("")?;
        let session = row["session"].as_str().unwrap_or_default();
        if row["artifact_id"].as_str() != Some(id)
            || (!session.is_empty() && engine.media_pairing_for(session)? != pairing)
        {
            return None;
        }
        Some(Self {
            origin: owner.form_event_origin(),
            pairing,
            session: session.to_owned(),
        })
    }
}

#[derive(PartialEq)]
pub(super) struct Question {
    owner: Owner,
    decision: String,
    revision: i64,
}

thread_local! {
    // Parallel to the window's ID-keyed choices and custom drafts. Never
    // transfer either to a replacement card, even at the same address.
    static ANSWERS: RefCell<HashMap<String, Question>> = RefCell::default();
}

impl Question {
    fn from_row(owner: Owner, row: &Value) -> Option<Self> {
        let decision = &row["decision"];
        if !matches!(row["type"].as_str(), Some("decision" | "question"))
            || decision["status"] != "pending"
        {
            return None;
        }
        Some(Self {
            owner,
            decision: decision["decision_id"]
                .as_str()
                .filter(|id| !id.is_empty())?
                .to_owned(),
            revision: decision["revision"].as_i64()?,
        })
    }

    fn current(engine: &Engine, id: &str) -> Option<Self> {
        let row = engine.artifact_row(id)?;
        Self::from_row(Owner::resolve(engine, id, &row)?, &row)
    }

    fn owns_answer(&self, id: &str) -> bool {
        ANSWERS.with_borrow(|answers| answers.get(id) == Some(self))
    }

    pub(super) fn has_answer(engine: &Engine, id: &str, row: &Value) -> bool {
        ANSWERS.with_borrow(|answers| {
            answers.get(id).is_some_and(|saved| {
                Owner::resolve(engine, id, row)
                    .and_then(|owner| Self::from_row(owner, row))
                    .as_ref() == Some(saved)
            })
        })
    }

    pub(super) fn bind(app: &App, id: &str) -> bool {
        let Some(target) = Self::current(&app.engine.borrow(), id) else {
            return false;
        };
        if target.owner.session != app.active_session() {
            return false;
        }
        ANSWERS.with_borrow_mut(|answers| {
            if answers.get(id) != Some(&target) {
                app.artifact_choices.borrow_mut().remove(id);
                app.artifact_drafts.borrow_mut().remove(id);
                answers.insert(id.to_owned(), target);
            }
        });
        true
    }

    pub(super) fn snooze(app: &App, id: &str, revision: i64, duration: Option<u32>) {
        let session = app.active_session();
        let mut engine = app.engine.borrow_mut();
        if let Some(target) = Self::current(&engine, id)
            && target.owner.session == session
            && target.revision == revision
        {
            engine.set_decision_snooze(&session, id, &target.decision, revision, duration);
        }
    }

    pub(super) fn submit(app: &App, id: &str, action: &str, body: Value) {
        let session = app.active_session();
        let mut engine = app.engine.borrow_mut();
        if let Some(target) = Self::current(&engine, id)
            && target.owner.session == session
            && (action == "dismiss" || target.owns_answer(id))
        {
            engine.send_decision(id, &target.decision, action, body, target.revision);
        } else {
            // i18n: the selected question or its computer changed before submission
            engine.report_error(&tr!("The question changed or is unavailable. Review it again."));
        }
    }
}

#[derive(PartialEq)]
struct Discard {
    id: String,
    owner: Owner,
    kind: String,
    version: Option<Value>,
    updated_at: i64,
    there: LeftThere,
}

impl Discard {
    fn from_row(owner: Owner, row: &Value) -> Option<Self> {
        let kind = row["type"].as_str()?;
        if matches!(kind, "" | "decision" | "question") {
            return None;
        }
        Some(Self {
            id: row["artifact_id"].as_str()?.to_owned(),
            owner,
            kind: kind.to_owned(),
            // Many artifact types have no version. Keep JSON types distinct.
            version: row.get("version").cloned(),
            updated_at: row["updated_at"].as_i64()?,
            there: LeftThere::of(row),
        })
    }

    fn current(engine: &Engine, id: &str) -> Option<Self> {
        let row = engine.artifact_row(id)?;
        Self::from_row(Owner::resolve(engine, id, &row)?, &row)
    }
}

/// Each surface keeps its own two-click confirmation.
#[derive(Default)]
pub(crate) struct DeleteConfirmation(Option<Discard>);

impl DeleteConfirmation {
    pub(crate) fn id(&self) -> Option<&str> {
        self.0.as_ref().map(|d| d.id.as_str())
    }

    /// What would be left of `id`, where the second press is waited for.
    pub(super) fn armed(&self, id: &str) -> Option<LeftThere> {
        self.0.as_ref().filter(|d| d.id == id).map(|d| d.there)
    }

    pub(crate) fn cancel(&mut self) {
        self.0 = None;
    }

    fn step(
        &mut self,
        id: &str,
        mut resolve: impl FnMut() -> Option<Discard>,
    ) -> Result<Option<Discard>, ()> {
        let armed = self.0.take();
        let current = resolve().ok_or(())?;
        let Some(saved) = armed.filter(|d| d.id == id) else {
            self.0 = Some(current);
            return Ok(None);
        };
        // Consume even a stale confirmation. Check once at confirmation,
        // then re-resolve for dispatch and use only the original timestamp.
        if saved != current || resolve().as_ref() != Some(&saved) {
            return Err(());
        }
        Ok(Some(saved))
    }

    /// True while waiting for confirmation. Otherwise pump the result or error.
    pub(crate) fn click(&mut self, engine: &mut Engine, id: &str) -> bool {
        // No callback or pump can change the route under this exclusive borrow.
        match self.step(id, || Discard::current(engine, id)) {
            Ok(None) => return true,
            Ok(Some(saved)) => engine.discard_artifact(&saved.id, saved.updated_at),
            // i18n: stale or unavailable artifact on Delete, in the chat, library or Updates
            Err(()) => engine.report_error(&tr!(
                "Nothing deleted. The artifact changed or is unavailable. Review it again."
            )),
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clarp_engine::Config;
    use serde_json::json;

    fn offline() -> Engine {
        Engine::new(
            Config {
                base_url: "https://same.invalid".into(),
                token: "fixture".into(),
                settings: clarp_core::settings::Settings::in_memory(),
                workspace_store: None,
                keyring: false,
                transcript_cache: None,
                form_events: None,
            },
            || {},
        )
        .unwrap()
    }

    fn owner(engine: &Engine, host: &str) -> Owner {
        Owner {
            origin: format!("{host}|{}", engine.base_url()),
            pairing: engine.media_pairing_for("").unwrap(),
            session: "author".into(),
        }
    }

    fn document() -> Value {
        json!({"type":"document", "artifact_id":"x", "session":"author",
               "title":"Notes", "content":"Draft", "version":1,
               "updated_at":9007199254740993_i64})
    }

    #[test]
    fn discard_keeps_the_exact_integer_and_allows_cancel_and_changed_selection() {
        let app = offline();
        let mut delete = DeleteConfirmation::default();
        let mut row = document();
        row.as_object_mut().unwrap().remove("version");
        let x = || Discard::from_row(owner(&app, "one"), &row);
        assert!(delete.step("x", x).unwrap().is_none());
        assert_eq!(delete.id(), Some("x"));
        delete.cancel();
        assert!(delete.step("x", x).unwrap().is_none());
        let mut other = row.clone();
        other["artifact_id"] = json!("y");
        let y = || Discard::from_row(owner(&app, "one"), &other);
        assert!(delete.step("y", y).unwrap().is_none());
        let saved = delete.step("y", y).unwrap().unwrap();
        assert_eq!(saved.id, "y");
        assert_eq!(saved.updated_at, 9007199254740993_i64);
        assert!(saved.owner.pairing == app.media_pairing_for("").unwrap());
        assert!(delete.id().is_none());
    }

    #[test]
    fn discard_rejects_replacement_at_confirmation_and_at_dispatch() {
        let app = offline();
        let replacement = offline();
        let original = || Discard::from_row(owner(&app, "one"), &document());
        for stage in [1, 2] {
            for change in ["origin", "pairing", "version", "stamp", "session", "kind", "shared", "gone"] {
                let mut delete = DeleteConfirmation::default();
                assert!(delete.step("x", original).unwrap().is_none());
                let mut reads = 0;
                let result = delete.step("x", || {
                    reads += 1;
                    if reads != stage {
                        return original();
                    }
                    let mut current = owner(&app, "one");
                    let mut row = document();
                    match change {
                        "origin" => current = owner(&app, "two"),
                        "pairing" => current = owner(&replacement, "one"),
                        "version" => row["version"] = json!("1"),
                        "stamp" => row["updated_at"] = json!(9007199254740992_i64),
                        "session" => current.session = "another".into(),
                        "kind" => row["type"] = json!("question"),
                        "shared" => row["org_sync"] = json!({"org_id": "org_alpha", "org_artifact_id": "art_1", "state": "live"}),
                        _ => return None,
                    }
                    Discard::from_row(current, &row)
                });
                assert!(result.is_err(), "{change} at read {stage}");
                assert!(delete.id().is_none());
                assert!(delete.step("x", original).unwrap().is_none());
            }
        }
    }

    #[test]
    fn a_missing_row_clears_confirmation_and_reports_a_visible_error() {
        let mut app = offline();
        let mut delete = DeleteConfirmation::default();
        let original = || Discard::from_row(owner(&app, "one"), &document());
        assert!(delete.step("x", original).unwrap().is_none());
        assert!(!delete.click(&mut app, "x"));
        assert!(delete.id().is_none());
        assert!(!app.error().is_empty());
        assert!(!app.update_action_pending("artifact-discard", "x"));
        let mut row = document();
        row.as_object_mut().unwrap().remove("updated_at");
        assert!(Discard::from_row(owner(&app, "one"), &row).is_none());
    }

    #[test]
    fn custom_answers_belong_to_one_pairing_session_and_decision_revision() {
        let app = offline();
        let replacement = offline();
        let mut row = json!({"type":"question", "artifact_id":"x", "session":"author",
            "decision":{"decision_id":"where", "revision":7, "status":"pending",
                        "response_type":"single_choice", "allow_custom_text":true,
                        "options":[{"id":"oslo","label":"Oslo"}]}});
        let original = Question::from_row(owner(&app, "one"), &row).unwrap();
        ANSWERS.with_borrow_mut(|a| {
            a.insert("x".into(), original);
        });
        let matches = |owner: Owner, row: &Value| {
            Question::from_row(owner, row).is_some_and(|question| question.owns_answer("x"))
        };
        assert!(matches(owner(&app, "one"), &row));
        assert!(!matches(owner(&app, "two"), &row));
        assert!(!matches(owner(&replacement, "one"), &row));
        let mut peer = owner(&app, "one");
        peer.session = "@peer/author".into();
        assert!(!matches(peer, &row));
        row["decision"]["decision_id"] = json!("another");
        assert!(!matches(owner(&app, "one"), &row));
        row["decision"]["decision_id"] = json!("where");
        row["decision"]["revision"] = json!(8);
        assert!(!matches(owner(&app, "one"), &row));
        row["decision"]["status"] = json!("resolved");
        assert!(Question::from_row(owner(&app, "one"), &row).is_none());
        ANSWERS.with_borrow_mut(|a| a.clear());
    }
}
