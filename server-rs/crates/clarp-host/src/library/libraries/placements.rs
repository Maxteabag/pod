//! An old client moves the primary. New clients may also file the same artifact elsewhere.
//! The library lock protects the catalog and its owner hints through the maker's append.
use super::*;

enum Action {
    Add,
    Remove,
    Move,
}

struct EditPlacement {
    action: Action,
    target: String,
    expected: Option<u64>,
    legacy: bool,
}

impl EditPlacement {
    fn parse(body: &[u8], legacy: bool) -> Result<Self, ApiError> {
        let data = object(body)?;
        let target = data
            .get("library_id")
            .and_then(Value::as_str)
            .ok_or_else(|| refused(StatusCode::BAD_REQUEST, "library_id must be a string"))?
            .to_owned();
        let action = if legacy {
            Action::Move
        } else {
            match data.get("action").and_then(Value::as_str) {
                Some("add") => Action::Add,
                Some("remove") => Action::Remove,
                Some("move") => Action::Move,
                _ => {
                    return Err(refused(
                        StatusCode::BAD_REQUEST,
                        "expected add, remove or move",
                    ));
                }
            }
        };
        let expected = if legacy || matches!(action, Action::Add) {
            None
        } else {
            let revision = data
                .get("if_revision")
                .and_then(Value::as_str)
                .and_then(|s| s.strip_prefix('m'))
                .and_then(|s| s.parse::<u64>().ok().filter(|n| n.to_string() == s))
                .ok_or_else(|| {
                    refused(StatusCode::BAD_REQUEST, "a valid if_revision is required")
                })?;
            Some(revision)
        };
        Ok(Self {
            action,
            target,
            expected,
            legacy,
        })
    }

    async fn apply(self, app: &App, id: String, reader: &Reader) -> Result<Value, ApiError> {
        let _guard = app.library_cache.library_writes.lock().await;
        let member = readable(app, reader, &id)
            .await?
            .ok_or_else(|| refused(StatusCode::NOT_FOUND, "artifact not found"))?;
        let view = member.agent.view();
        let current = view
            .books
            .artifacts
            .get(&id)
            .filter(|a| artifact_is_listed(a))
            .ok_or_else(|| refused(StatusCode::NOT_FOUND, "artifact not found"))?;
        if self
            .expected
            .is_some_and(|rev| rev != current.memberships.generation())
        {
            return Err(conflict_with(
                app,
                &member,
                current,
                "library_membership_changed",
                "The artifact's libraries changed. Read them again.",
            ));
        }
        let primary = current.effective_library_id();
        let own = home(&member.record);
        let mut target = self.target;
        let moving = matches!(self.action, Action::Move);
        if moving && (target.is_empty() || target == own) {
            target = own;
        } else {
            if target.is_empty() {
                return Err(refused(
                    StatusCode::BAD_REQUEST,
                    "library_id cannot be empty",
                ));
            }
            reject_received(&target)?;
            if target == primary && matches!(self.action, Action::Remove) {
                return Err(conflict_with(
                    app,
                    &member,
                    current,
                    "primary_library",
                    "Move the primary library instead.",
                ));
            }
            if target != primary || moving {
                reject_agent_namespace(&target)?;
                prepare_assignment(
                    app,
                    &target,
                    &member.record.agent_id,
                    !matches!(self.action, Action::Remove),
                )
                .await?;
            }
        }
        let change = match self.action {
            Action::Add => Placement::Add(target),
            Action::Remove => Placement::Remove(target),
            Action::Move => Placement::Move(target),
        };
        let done = ask_agent(
            &member,
            Want::Place {
                artifact_id: id.clone(),
                change,
                expected: self.expected,
            },
        )
        .await?;
        if done.changed {
            notify(app);
        }
        let primary = done.artifact["library_id"]
            .as_str()
            .ok_or_else(|| refused(StatusCode::INTERNAL_SERVER_ERROR, "missing primary library"))?;
        let label = name(&app.fleet.directory(), primary, &member.record.persona);
        let mut answer =
            json!({"ok":true, "artifact_id":id,"library_id":primary,"library_name":label});
        if !self.legacy {
            answer["library_ids"] = done.artifact["library_ids"].clone();
            answer["library_revision"] = done.artifact["library_revision"].clone();
        }
        Ok(answer)
    }
}

fn conflict_with(
    app: &App,
    member: &Member,
    artifact: &Artifact,
    code: &str,
    message: &str,
) -> ApiError {
    let primary = artifact.effective_library_id();
    let label = name(&app.fleet.directory(), &primary, &member.record.persona);
    let mut row =
        json!({"artifact_id":artifact.artifact_id,"library_id":primary,"library_name":label});
    artifact.show_memberships(&mut row);
    ApiError::custom(
        StatusCode::CONFLICT,
        message,
        json!({"error":message,"code":code,"current":row}),
    )
}

pub(in crate::library) async fn edit_placement(
    app: &App,
    id: &str,
    body: &[u8],
    principal: &Principal,
    headers: &HeaderMap,
    legacy: bool,
) -> Result<Value, ApiError> {
    events::full(principal)?;
    let edit = EditPlacement::parse(body, legacy)?;
    let reader = reader_of(app, Some(principal), headers).await?;
    let app = app.clone();
    let id = id.to_owned();
    committed(async move { edit.apply(&app, id, &reader).await }).await
}
